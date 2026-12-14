//! Engine-owned, provider-neutral agent execution loop.
//!
//! One run turns a natural-language question into a sequence of bounded model
//! decisions and authorized read-only tool executions, then a typed answer.
//! The loop lives in the engine, never in the terminal: clients consume
//! [`AgentEvent`]s and render them. Providers are adapters behind
//! [`AgentTransport`]; their capabilities decide the decision protocol and the
//! context budget, never the shape of this runtime.

pub mod capabilities;
pub mod consent;
pub mod context;
pub mod decision;
pub mod evidence;
pub mod patch_review;
pub mod protocol;

#[cfg(test)]
mod loop_tests;

use crate::provider::{ProviderError, Usage};
use crate::tools::{
    edit, new_operation_id, AuthorizedScope, Cancellation, ToolFailure, ToolOutcome, ToolStatus,
};
use crate::verification::{
    SnapshotLimits, StageResult, VerificationApproval, VerificationCapability, VerificationError,
    VerificationFailureKind, VerificationGate, VerificationOutcome, VerificationReport,
    VerificationSession, VerificationStageEvent,
};
use capabilities::ProviderProfile;
use consent::{ApprovalDecision, ApprovalGate, ApprovalRequest, ProviderConsent, RunConsent};
use context::{AgentMessage, Conversation};
use decision::{
    resolve_answer, validate_calls, AgentAnswer, AgentToolCall, AnswerKind, RawToolCall,
};
use evidence::{is_authorization_failure, Observation};
use patch_review::{PatchGate, PatchReviewRequest};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tokio::sync::watch;

/// Default host-owned limits. Every one is explicit and configurable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLimits {
    /// Filesystem tool executions per run.
    pub max_tool_calls: usize,
    /// Provider requests per run, including repairs.
    pub max_requests: usize,
    /// Schema-repair turns per run.
    pub max_repairs: usize,
    /// Total observation bytes placed in the conversation.
    pub max_observation_bytes: u64,
    /// One observation's maximum bytes.
    pub max_observation_bytes_per_tool: u64,
    /// Request context budget in bytes.
    pub max_context_bytes: u64,
    /// Space kept for the model's answer.
    pub reserved_answer_bytes: u64,
    /// Overall run deadline.
    pub deadline: Option<Duration>,
}

impl AgentLimits {
    pub fn defaults() -> Self {
        Self {
            max_tool_calls: 10,
            max_requests: 12,
            max_repairs: 2,
            max_observation_bytes: 256 * 1024,
            max_observation_bytes_per_tool: 48 * 1024,
            max_context_bytes: 192 * 1024,
            reserved_answer_bytes: 16 * 1024,
            deadline: Some(Duration::from_secs(180)),
        }
    }

    /// A tight envelope for tests and small providers.
    pub fn compact() -> Self {
        Self {
            max_tool_calls: 4,
            max_requests: 5,
            max_repairs: 1,
            max_observation_bytes: 16 * 1024,
            max_observation_bytes_per_tool: 8 * 1024,
            max_context_bytes: 64 * 1024,
            reserved_answer_bytes: 4 * 1024,
            deadline: Some(Duration::from_secs(30)),
        }
    }
}

/// Lifecycle of one run, shared by every client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Idle,
    Preparing,
    WaitingForProvider,
    ReceivingDecision,
    AwaitingAuthorization,
    /// A prepared edit proposal waits for the owner's per-patch decision.
    AwaitingPatchReview,
    /// The owner is deciding whether one verification program may run.
    AwaitingExecutionApproval,
    /// A verification snapshot is being built, compiled or tested.
    Verifying,
    /// The approved changes are being written to the workspace.
    ApplyingChanges,
    ExecutingTool,
    ReceivingObservation,
    GeneratingAnswer,
    Completed,
    Cancelled,
    Failed,
    BudgetExhausted,
}

impl AgentState {
    pub fn label(self) -> &'static str {
        match self {
            AgentState::Idle => "idle",
            AgentState::Preparing => "preparing",
            AgentState::WaitingForProvider => "waiting for provider",
            AgentState::ReceivingDecision => "receiving decision",
            AgentState::AwaitingAuthorization => "awaiting authorization",
            AgentState::AwaitingPatchReview => "awaiting patch review",
            AgentState::AwaitingExecutionApproval => "awaiting execution approval",
            AgentState::Verifying => "verifying",
            AgentState::ApplyingChanges => "applying changes",
            AgentState::ExecutingTool => "executing tool",
            AgentState::ReceivingObservation => "receiving observation",
            AgentState::GeneratingAnswer => "generating answer",
            AgentState::Completed => "completed",
            AgentState::Cancelled => "cancelled",
            AgentState::Failed => "failed",
            AgentState::BudgetExhausted => "budget exhausted",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            AgentState::Completed
                | AgentState::Cancelled
                | AgentState::Failed
                | AgentState::BudgetExhausted
        )
    }
}

/// Why a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStopReason {
    Completed,
    Cancelled,
    Failed(String),
    BudgetExhausted(String),
    ProviderAccessDenied,
    ProviderAccessRevoked,
    NoProgress(String),
}

impl AgentStopReason {
    pub fn label(&self) -> &'static str {
        match self {
            AgentStopReason::Completed => "completed",
            AgentStopReason::Cancelled => "cancelled",
            AgentStopReason::Failed(_) => "failed",
            AgentStopReason::BudgetExhausted(_) => "budget exhausted",
            AgentStopReason::ProviderAccessDenied => "provider access denied",
            AgentStopReason::ProviderAccessRevoked => "provider access revoked",
            AgentStopReason::NoProgress(_) => "no progress",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            AgentStopReason::Failed(detail)
            | AgentStopReason::BudgetExhausted(detail)
            | AgentStopReason::NoProgress(detail) => Some(detail),
            _ => None,
        }
    }
}

/// Measured facts for one provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestStat {
    pub elapsed_ms: u64,
    pub usage: Usage,
}

/// Measured run facts. No content, no credentials, no invented values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentStats {
    /// Provider request attempts, including repairs and failures.
    pub requests: usize,
    pub tool_calls: usize,
    pub repairs: usize,
    pub observation_bytes: u64,
    pub duplicate_calls: usize,
    /// Cumulative provider-reported usage (unmeasured fields stay `None`).
    pub usage: Usage,
    /// Wall-clock duration of the whole run.
    pub total_ms: u64,
    /// Time spent awaiting provider responses.
    pub provider_ms: u64,
    /// Time spent executing project tools.
    pub tool_ms: u64,
    /// Time spent waiting for the user's consent decision.
    pub approval_ms: u64,
    /// Time spent waiting for the user's patch review decisions.
    pub review_ms: u64,
    /// One entry per successful provider response, in order.
    pub per_request: Vec<RequestStat>,
}

impl AgentStats {
    pub fn summary(&self) -> String {
        let mut parts = vec![
            format!("{} request(s)", self.requests),
            format!("{} tool call(s)", self.tool_calls),
        ];
        if self.repairs > 0 {
            parts.push(format!("{} repair turn(s)", self.repairs));
        }
        if let Some(prompt) = self.usage.prompt_tokens {
            parts.push(format!("{prompt} prompt tokens"));
        }
        if let Some(completion) = self.usage.completion_tokens {
            parts.push(format!("{completion} completion tokens"));
        }
        parts.join(" · ")
    }

    /// Compact timing line for the terminal activity group. Only measured
    /// durations appear; a provider that reports no usage shows "unmeasured".
    pub fn telemetry_line(&self) -> String {
        let mut parts = vec![
            format!("{:.1}s total", self.total_ms as f64 / 1000.0),
            format!("{} request(s)", self.requests),
            format!("provider {:.1}s", self.provider_ms as f64 / 1000.0),
            format!("tools {:.1}s", self.tool_ms as f64 / 1000.0),
        ];
        if self.approval_ms > 0 {
            parts.push(format!("approval {:.1}s", self.approval_ms as f64 / 1000.0));
        }
        if self.review_ms > 0 {
            parts.push(format!("review {:.1}s", self.review_ms as f64 / 1000.0));
        }
        if self.usage.prompt_tokens.is_some() || self.usage.completion_tokens.is_some() {
            let in_tokens = self
                .usage
                .prompt_tokens
                .map(|value| value.to_string())
                .unwrap_or_else(|| String::from("?"));
            let out_tokens = self
                .usage
                .completion_tokens
                .map(|value| value.to_string())
                .unwrap_or_else(|| String::from("?"));
            parts.push(format!("in {in_tokens} / out {out_tokens}"));
            if let Some(cached) = self.usage.cached_tokens {
                parts.push(format!("cached {cached}"));
            }
        } else {
            parts.push(String::from("usage unmeasured"));
        }
        parts.join(" · ")
    }
}

/// Final state of a run. Kept even when a budget stops the work, so observed
/// evidence is never discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOutcome {
    pub run_id: String,
    pub state: AgentState,
    pub stop: AgentStopReason,
    pub answer: Option<AgentAnswer>,
    pub observations: Vec<Observation>,
    pub stats: AgentStats,
    /// Last streamed assistant text when the run did not close with an answer.
    pub partial_text: String,
}

impl AgentOutcome {
    /// A run that never started (authorization or scope failure).
    pub fn failed(run_id: impl Into<String>, stop: AgentStopReason) -> Self {
        let state = match &stop {
            AgentStopReason::Cancelled => AgentState::Cancelled,
            AgentStopReason::BudgetExhausted(_) => AgentState::BudgetExhausted,
            _ => AgentState::Failed,
        };
        Self {
            run_id: run_id.into(),
            state,
            stop,
            answer: None,
            observations: Vec::new(),
            stats: AgentStats::default(),
            partial_text: String::new(),
        }
    }

    pub fn summary(&self) -> String {
        let mut text = self.stop.label().to_string();
        if let Some(detail) = self.stop.detail() {
            text.push_str(": ");
            text.push_str(detail);
        }
        if let Some(answer) = &self.answer {
            text.push_str(" · ");
            text.push_str(&answer.summary());
        }
        text
    }

    /// Every observed evidence reference, newest last - the auditable trail.
    pub fn evidence(&self) -> Vec<String> {
        self.observations
            .iter()
            .map(|observation| format!("{} = {}", observation.evidence_id, observation.reference()))
            .collect()
    }
}

/// Events the terminal (or any client) renders. Only real execution is
/// reported; nothing is invented for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    State(AgentState),
    /// A validated tool call is about to execute.
    ToolStarted {
        call_id: String,
        label: String,
    },
    /// A tool finished; `activity` is a compact human line.
    ToolFinished {
        call_id: String,
        activity: String,
        evidence_id: String,
    },
    /// Streamed assistant text for the current turn.
    AnswerDelta(String),
    /// The run needs the user's consent before sending project content.
    ApprovalNeeded {
        request: Box<ApprovalRequest>,
    },
    /// A prepared edit proposal needs the user's per-patch decision. Nothing
    /// has been written at this point.
    PatchReviewNeeded {
        request: Box<PatchReviewRequest>,
    },
    /// Verification progress: approval prompt, stage results, final report.
    Verification(Box<VerificationUpdate>),
    Usage(Usage),
    /// Terminal event. Always last.
    Finished(Box<AgentOutcome>),
}

/// What a client renders while verification runs. Every variant is a measured
/// fact from the verification engine, never an optimistic placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationUpdate {
    Preparing,
    /// The owner is asked to approve one exact program.
    ApprovalNeeded(Box<VerificationApproval>),
    StageStarted(VerificationCapability),
    StageFinished(Box<StageResult>),
    CleaningUp,
    /// Terminal for the verification: outcome, diagnostics and evidence.
    Finished(Box<VerificationReport>),
}

/// Verification configuration and approval channel for one agent run.
pub struct VerificationRun {
    pub session: VerificationSession,
    pub gate: VerificationGate,
}

impl VerificationRun {
    /// No verification (the behavior before PR #31).
    pub fn disabled() -> Self {
        Self {
            session: VerificationSession::disabled(),
            gate: VerificationGate::Scripted(std::collections::VecDeque::new()),
        }
    }
}

impl std::fmt::Debug for VerificationRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerificationRun")
            .field("session", &self.session)
            .field("gate", &self.gate)
            .finish()
    }
}

/// One request to a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentModelRequest {
    pub messages: Vec<AgentMessage>,
    pub tools: Vec<decision::ToolSpec>,
    /// Stable prefix key for providers that cache prompts; `None` disables it.
    pub cache_key: Option<String>,
}

/// One normalized provider reply: text plus any tool proposals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentModelReply {
    pub content: String,
    pub tool_calls: Vec<RawToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Usage,
}

/// The adapter boundary. Implementations translate [`AgentModelRequest`] to a
/// provider wire format and normalize the reply; the engine never sees
/// provider JSON.
#[allow(async_fn_in_trait)]
pub trait AgentTransport {
    fn profile(&self) -> &ProviderProfile;

    async fn complete(
        &self,
        request: &AgentModelRequest,
        cancel: watch::Receiver<bool>,
        events: &mut Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError>;
}

/// Public facts about the workspace, without its absolute path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryRole {
    User,
    Assistant,
}

/// Prior conversation turn supplied to the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMessage {
    pub role: HistoryRole,
    pub content: String,
}

/// Everything a run needs that is not a capability.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub run_id: String,
    pub question: String,
    pub workspace: WorkspaceSummary,
    pub history: Vec<HistoryMessage>,
    pub limits: AgentLimits,
}

/// Internal progress accumulator.
struct Progress {
    run_id: String,
    stats: AgentStats,
    observations: Vec<Observation>,
    partial_text: String,
    deadline: Option<tokio::time::Instant>,
    started: std::time::Instant,
}

impl Progress {
    fn known(&self) -> Vec<decision::KnownEvidence> {
        self.observations.iter().map(Observation::known).collect()
    }

    fn deadline_exceeded(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
    }

    fn merge_usage(&mut self, usage: &Usage) {
        let merge = |slot: &mut Option<u64>, value: Option<u64>| {
            if let Some(value) = value {
                *slot = Some(slot.unwrap_or(0) + value);
            }
        };
        merge(&mut self.stats.usage.prompt_tokens, usage.prompt_tokens);
        merge(&mut self.stats.usage.cached_tokens, usage.cached_tokens);
        merge(
            &mut self.stats.usage.completion_tokens,
            usage.completion_tokens,
        );
        merge(&mut self.stats.usage.total_tokens, usage.total_tokens);
    }

    async fn finish(
        mut self,
        events: &mut Sender<AgentEvent>,
        stop: AgentStopReason,
        answer: Option<AgentAnswer>,
    ) -> AgentOutcome {
        let state = match &stop {
            AgentStopReason::Completed => AgentState::Completed,
            AgentStopReason::Cancelled => AgentState::Cancelled,
            AgentStopReason::BudgetExhausted(_) => AgentState::BudgetExhausted,
            _ => AgentState::Failed,
        };
        self.stats.total_ms = self.started.elapsed().as_millis() as u64;
        let outcome = AgentOutcome {
            run_id: std::mem::take(&mut self.run_id),
            state,
            stop,
            answer,
            observations: std::mem::take(&mut self.observations),
            stats: std::mem::take(&mut self.stats),
            partial_text: std::mem::take(&mut self.partial_text),
        };
        let _ = events.send(AgentEvent::State(state)).await;
        let _ = events
            .send(AgentEvent::Finished(Box::new(outcome.clone())))
            .await;
        outcome
    }
}

async fn emit(events: &mut Sender<AgentEvent>, event: AgentEvent) {
    let _ = events.send(event).await;
}

async fn until_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending::<()>().await,
    }
}

/// Execute one agent run.
///
/// The caller has already authorized filesystem access ([`AuthorizedScope`]).
/// Provider-bound content additionally requires [`ProviderConsent`], checked
/// before every tool execution and every request that carries observations.
#[allow(clippy::too_many_arguments)]
pub async fn run_agent<T: AgentTransport>(
    config: AgentConfig,
    transport: &T,
    scope: Arc<AuthorizedScope>,
    consent: ProviderConsent,
    mut approvals: ApprovalGate,
    mut patches: PatchGate,
    mut verification: VerificationRun,
    cancel: watch::Receiver<bool>,
    events: &mut Sender<AgentEvent>,
) -> AgentOutcome {
    let profile = transport.profile().clone();
    let mut progress = Progress {
        run_id: config.run_id.clone(),
        stats: AgentStats::default(),
        observations: Vec::new(),
        partial_text: String::new(),
        deadline: config
            .limits
            .deadline
            .map(|duration| tokio::time::Instant::now() + duration),
        started: std::time::Instant::now(),
    };
    let mut run_consent = RunConsent::new(&consent);
    let mut conversation = Conversation::new(
        &config.workspace,
        &config.history,
        &config.question,
        run_consent.is_authorized(),
    );
    let mut tools_enabled = true;
    let mut call_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut last_observation: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut authorization_streak = 0usize;

    emit(events, AgentEvent::State(AgentState::Preparing)).await;

    'run: loop {
        if *cancel.borrow() {
            return progress
                .finish(events, AgentStopReason::Cancelled, None)
                .await;
        }
        if progress.deadline_exceeded() {
            return progress
                .finish(
                    events,
                    AgentStopReason::BudgetExhausted(String::from("run deadline reached")),
                    None,
                )
                .await;
        }
        if progress.stats.requests >= config.limits.max_requests {
            return progress
                .finish(
                    events,
                    AgentStopReason::BudgetExhausted(format!(
                        "provider request budget ({} requests) reached",
                        config.limits.max_requests
                    )),
                    None,
                )
                .await;
        }
        if !progress.observations.is_empty() && !run_consent.is_authorized() {
            let stop = if run_consent.was_revoked() {
                AgentStopReason::ProviderAccessRevoked
            } else {
                AgentStopReason::ProviderAccessDenied
            };
            return progress.finish(events, stop, None).await;
        }

        let budget = context::request_budget(&profile, &config.limits);
        let (messages, _context_stats) = conversation.assemble(budget);
        let request = AgentModelRequest {
            messages,
            tools: if tools_enabled {
                decision::tool_catalog()
            } else {
                Vec::new()
            },
            cache_key: Some(format!("recall-{}", config.run_id)),
        };

        emit(events, AgentEvent::State(AgentState::WaitingForProvider)).await;
        progress.stats.requests += 1;
        let mut cancel_select = cancel.clone();
        // A cloned sender keeps the call future from borrowing `events`, so
        // the ending branches can still emit.
        let mut call_events = events.clone();
        let call_started = std::time::Instant::now();
        let call = transport.complete(&request, cancel.clone(), &mut call_events);
        tokio::pin!(call);
        let reply = tokio::select! {
            biased;
            _ = cancel_select.changed() => {
                return progress.finish(events, AgentStopReason::Cancelled, None).await;
            }
            _ = until_deadline(progress.deadline) => {
                return progress.finish(events, AgentStopReason::BudgetExhausted(String::from("run deadline reached")), None).await;
            }
            result = &mut call => result,
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(ProviderError::Cancelled) => {
                return progress
                    .finish(events, AgentStopReason::Cancelled, None)
                    .await;
            }
            Err(ProviderError::Timeout) => {
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(String::from("provider timeout")),
                        None,
                    )
                    .await;
            }
            Err(ProviderError::InvalidDecision(message)) => {
                // A malformed decision is repairable within the run's budget.
                if progress.stats.repairs >= config.limits.max_repairs {
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(format!(
                                "the model kept returning malformed decisions ({message})"
                            )),
                            None,
                        )
                        .await;
                }
                progress.stats.repairs += 1;
                conversation.push_group(vec![AgentMessage::User(format!(
                    "[protocol] Your previous reply was rejected: {message}. \
                     Reply with one decision in the agreed format, using only the provided tools."
                ))]);
                continue;
            }
            Err(error) => {
                return progress
                    .finish(events, AgentStopReason::Failed(error.to_string()), None)
                    .await;
            }
        };
        let call_ms = call_started.elapsed().as_millis() as u64;
        progress.stats.provider_ms += call_ms;
        progress.stats.per_request.push(RequestStat {
            elapsed_ms: call_ms,
            usage: reply.usage.clone(),
        });
        progress.merge_usage(&reply.usage);
        if reply.usage.prompt_tokens.is_some()
            || reply.usage.completion_tokens.is_some()
            || reply.usage.total_tokens.is_some()
            || reply.usage.cached_tokens.is_some()
        {
            emit(events, AgentEvent::Usage(reply.usage.clone())).await;
        }
        emit(events, AgentEvent::State(AgentState::ReceivingDecision)).await;
        progress.partial_text = reply.content.clone();

        if reply.tool_calls.is_empty() {
            // Closing turn: a final answer (or a question, or a refusal).
            let answer =
                resolve_answer(AnswerKind::Answer, reply.content.clone(), &progress.known());
            emit(events, AgentEvent::State(AgentState::GeneratingAnswer)).await;
            return progress
                .finish(events, AgentStopReason::Completed, Some(answer))
                .await;
        }

        let calls = match validate_calls(&reply.tool_calls) {
            Ok(calls) => calls,
            Err(error) => {
                if progress.stats.repairs >= config.limits.max_repairs {
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(format!(
                                "the model kept proposing invalid tool calls ({error})"
                            )),
                            None,
                        )
                        .await;
                }
                progress.stats.repairs += 1;
                let mut group = vec![AgentMessage::AssistantToolCalls {
                    content: (!reply.content.is_empty()).then(|| reply.content.clone()),
                    calls: reply.tool_calls.clone(),
                }];
                for call in &reply.tool_calls {
                    group.push(AgentMessage::ToolResult {
                        call_id: call.id.clone(),
                        content: format!(
                            "The host rejected this proposal: {error}. Nothing was executed. \
                             Use only the provided tools with valid JSON arguments."
                        ),
                    });
                }
                conversation.push_group(group);
                continue;
            }
        };

        if !tools_enabled && !calls.is_empty() {
            let mut group = vec![AgentMessage::AssistantToolCalls {
                content: (!reply.content.is_empty()).then(|| reply.content.clone()),
                calls: reply.tool_calls.clone(),
            }];
            for call in &reply.tool_calls {
                group.push(AgentMessage::ToolResult {
                    call_id: call.id.clone(),
                    content: String::from(
                        "Tools are disabled for this run after the user denied project access. \
                         Answer from the conversation only.",
                    ),
                });
            }
            conversation.push_group(group);
            continue;
        }

        if let Some(control) = calls.iter().find(|call| call.is_control()) {
            let (kind, text) = match control {
                AgentToolCall::Clarify { question } => (
                    AnswerKind::Clarification {
                        question: question.clone(),
                    },
                    question.clone(),
                ),
                AgentToolCall::Insufficient { summary } => (
                    AnswerKind::InsufficientEvidence {
                        summary: summary.clone(),
                    },
                    summary.clone(),
                ),
                _ => unreachable!("is_control"),
            };
            let answer = resolve_answer(kind, text, &progress.known());
            return progress
                .finish(events, AgentStopReason::Completed, Some(answer))
                .await;
        }

        // Execute the turn's calls in order, all or nothing after validation.
        let mut group = vec![AgentMessage::AssistantToolCalls {
            content: (!reply.content.is_empty()).then(|| reply.content.clone()),
            calls: reply.tool_calls.clone(),
        }];
        for (call, raw) in calls.iter().zip(reply.tool_calls.iter()) {
            if *cancel.borrow() {
                return progress
                    .finish(events, AgentStopReason::Cancelled, None)
                    .await;
            }
            if progress.deadline_exceeded() {
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(String::from("run deadline reached")),
                        None,
                    )
                    .await;
            }
            if progress.stats.tool_calls >= config.limits.max_tool_calls {
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(format!(
                            "tool budget ({} calls) reached",
                            config.limits.max_tool_calls
                        )),
                        None,
                    )
                    .await;
            }
            if progress.stats.observation_bytes >= config.limits.max_observation_bytes {
                return progress
                    .finish(
                        events,
                        AgentStopReason::BudgetExhausted(String::from(
                            "observation byte budget reached",
                        )),
                        None,
                    )
                    .await;
            }

            // Provider-bound content needs consent; local trust is not enough.
            if !run_consent.is_authorized() {
                if run_consent.was_revoked() {
                    return progress
                        .finish(events, AgentStopReason::ProviderAccessRevoked, None)
                        .await;
                }
                let request = ApprovalRequest::new(
                    &config.workspace.name,
                    &profile.name,
                    &profile.host,
                    &call.label(),
                );
                emit(
                    events,
                    AgentEvent::ApprovalNeeded {
                        request: Box::new(request.clone()),
                    },
                )
                .await;
                emit(events, AgentEvent::State(AgentState::AwaitingAuthorization)).await;
                let mut cancel_wait = cancel.clone();
                let approval_started = std::time::Instant::now();
                let decision = tokio::select! {
                    biased;
                    _ = cancel_wait.changed() => {
                        return progress.finish(events, AgentStopReason::Cancelled, None).await;
                    }
                    decision = approvals.ask(&request) => decision,
                };
                progress.stats.approval_ms += approval_started.elapsed().as_millis() as u64;
                match decision {
                    ApprovalDecision::AllowOnce => run_consent.grant_once(),
                    ApprovalDecision::AllowSession => run_consent.grant_session(),
                    ApprovalDecision::Deny => {
                        run_consent.deny();
                        tools_enabled = false;
                        for pending in &reply.tool_calls {
                            group.push(AgentMessage::ToolResult {
                                call_id: pending.id.clone(),
                                content: String::from(
                                    "The user denied project content transmission. \
                                     Answer without project access.",
                                ),
                            });
                        }
                        conversation.push_group(group);
                        continue 'run;
                    }
                }
                if !run_consent.is_authorized() {
                    return progress
                        .finish(events, AgentStopReason::ProviderAccessRevoked, None)
                        .await;
                }
            }

            let key = call.canonical_key();
            let count = call_counts.entry(key.clone()).or_insert(0);
            *count += 1;
            if *count >= 3 {
                progress.stats.duplicate_calls += 1;
                return progress
                    .finish(
                        events,
                        AgentStopReason::NoProgress(format!(
                            "the model repeated the same tool call {} times",
                            *count
                        )),
                        None,
                    )
                    .await;
            }

            let operation_id =
                new_operation_id(call.tool_kind().expect("control calls were handled above"));
            let Some(tool_request) = call.to_request(operation_id) else {
                unreachable!("control calls were handled above");
            };
            emit(
                events,
                AgentEvent::ToolStarted {
                    call_id: raw.id.clone(),
                    label: call.label(),
                },
            )
            .await;
            emit(events, AgentEvent::State(AgentState::ExecutingTool)).await;
            let cancellation = Cancellation::new();
            let token = cancellation.clone();
            let scope_for_tool = Arc::clone(&scope);
            let request_for_tool = tool_request.clone();
            let mut handle = tokio::task::spawn_blocking(move || {
                request_for_tool.execute(&scope_for_tool, &token)
            });
            let mut cancel_tool = cancel.clone();
            let tool_started = std::time::Instant::now();
            let outcome = tokio::select! {
                biased;
                _ = cancel_tool.changed() => {
                    cancellation.cancel();
                    return progress.finish(events, AgentStopReason::Cancelled, None).await;
                }
                _ = until_deadline(progress.deadline) => {
                    cancellation.cancel();
                    return progress.finish(events, AgentStopReason::BudgetExhausted(String::from("run deadline reached")), None).await;
                }
                result = &mut handle => match result {
                    Ok(outcome) => outcome,
                    Err(error) => ToolOutcome::failed(
                        tool_request.operation_id(),
                        scope.workspace_id(),
                        tool_request.kind(),
                        ToolFailure::Io { path: None, message: format!("tool task failed: {error}") },
                    ),
                },
            };
            progress.stats.tool_ms += tool_started.elapsed().as_millis() as u64;
            progress.stats.tool_calls += 1;
            emit(events, AgentEvent::State(AgentState::ReceivingObservation)).await;

            // A prepared edit proposal is reviewed by the owner before any
            // write. The engine keeps the exact proposed bytes and applies
            // only the approved patches, re-checking each binding first.
            let mut outcome = outcome;
            let mut verification_note: Option<String> = None;
            if outcome.status.is_success() {
                if let Some(proposal) = outcome.edit.as_ref().map(|edit| edit.proposal.clone()) {
                    let request = PatchReviewRequest::new(config.workspace.name.clone(), proposal);
                    emit(
                        events,
                        AgentEvent::PatchReviewNeeded {
                            request: Box::new(request.clone()),
                        },
                    )
                    .await;
                    emit(events, AgentEvent::State(AgentState::AwaitingPatchReview)).await;
                    if *cancel.borrow() {
                        return progress
                            .finish(events, AgentStopReason::Cancelled, None)
                            .await;
                    }
                    let mut cancel_wait = cancel.clone();
                    let review_started = std::time::Instant::now();
                    let answer = tokio::select! {
                        biased;
                        _ = cancel_wait.changed() => {
                            return progress.finish(events, AgentStopReason::Cancelled, None).await;
                        }
                        _ = until_deadline(progress.deadline) => {
                            return progress.finish(events, AgentStopReason::BudgetExhausted(String::from("run deadline reached")), None).await;
                        }
                        answer = patches.ask(&request.proposal) => answer,
                    };
                    progress.stats.review_ms += review_started.elapsed().as_millis() as u64;
                    if *cancel.borrow() {
                        return progress
                            .finish(events, AgentStopReason::Cancelled, None)
                            .await;
                    }
                    let proposal = request.proposal;
                    // Verification runs on the exact reviewed subset, before
                    // any write. Only a passing result (or an explicitly
                    // permitted unverified one) may proceed to application.
                    let selected: Vec<usize> = answer
                        .decisions
                        .iter()
                        .enumerate()
                        .filter(|(_, decision)| {
                            **decision == crate::tools::edit::PatchDecision::Apply
                        })
                        .map(|(index, _)| index)
                        .collect();
                    if !selected.is_empty() {
                        let requested = match call {
                            AgentToolCall::ProposeEdits {
                                verification: requested,
                                ..
                            } if !requested.is_empty() => requested.clone(),
                            _ => verification.session.default_capabilities.clone(),
                        };
                        let report = verify_proposal(
                            &mut verification,
                            &scope,
                            &proposal,
                            &selected,
                            &requested,
                            cancel.clone(),
                            events,
                        )
                        .await;
                        if *cancel.borrow() || report.outcome == VerificationOutcome::Cancelled {
                            return progress
                                .finish(events, AgentStopReason::Cancelled, None)
                                .await;
                        }
                        let permitted = verification.session.policy.permits_apply(report.outcome);
                        verification_note = Some(if report.is_verified() {
                            format!("verification passed ({})", report.outcome.label())
                        } else if permitted {
                            format!(
                                "applied WITHOUT successful verification ({})",
                                report.outcome.label()
                            )
                        } else {
                            format!(
                                "application blocked: verification {}",
                                report.outcome.label()
                            )
                        });
                        if !permitted {
                            outcome.status = ToolStatus::Failed;
                            outcome.failure = Some(ToolFailure::Unauthorized {
                                reason: format!(
                                    "the changes were not applied: verification did not pass ({})",
                                    report.outcome.label()
                                ),
                            });
                            if let Some(edit) = &mut outcome.edit {
                                edit.apply = Some(edit::ApplyReport::failed(
                                    proposal.proposal_id.clone(),
                                    outcome
                                        .failure
                                        .clone()
                                        .unwrap_or(ToolFailure::Unauthorized {
                                            reason: String::from("verification did not pass"),
                                        }),
                                ));
                            }
                        } else {
                            emit(events, AgentEvent::State(AgentState::ApplyingChanges)).await;
                            match apply_approved(
                                &scope,
                                &proposal,
                                &answer,
                                &cancel,
                                progress.deadline,
                            )
                            .await
                            {
                                ApplyStep::Report(report) => {
                                    let report = *report;
                                    if let Some(edit) = &mut outcome.edit {
                                        if !report.is_success() {
                                            outcome.status = ToolStatus::Failed;
                                            outcome.failure = report.failure.clone();
                                        }
                                        edit.apply = Some(report);
                                    }
                                }
                                ApplyStep::Cancelled => {
                                    return progress
                                        .finish(events, AgentStopReason::Cancelled, None)
                                        .await;
                                }
                                ApplyStep::Deadline => {
                                    return progress
                                        .finish(
                                            events,
                                            AgentStopReason::BudgetExhausted(String::from(
                                                "run deadline reached",
                                            )),
                                            None,
                                        )
                                        .await;
                                }
                            }
                        }
                    } else {
                        emit(events, AgentEvent::State(AgentState::ApplyingChanges)).await;
                        let report = edit::apply(&scope, &proposal, &answer, &Cancellation::new());
                        if let Some(edit) = &mut outcome.edit {
                            if !report.is_success() {
                                outcome.status = ToolStatus::Failed;
                                outcome.failure = report.failure.clone();
                            }
                            edit.apply = Some(report);
                        }
                    }
                }
            }

            if is_authorization_failure(&outcome) {
                authorization_streak += 1;
                if authorization_streak >= 3 {
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(String::from(
                                "repeated authorization failures for the same kind of request",
                            )),
                            None,
                        )
                        .await;
                }
            } else {
                authorization_streak = 0;
            }

            let evidence_id = format!("E{}", progress.observations.len() + 1);
            let remaining = config
                .limits
                .max_observation_bytes
                .saturating_sub(progress.stats.observation_bytes);
            let observation =
                Observation::new(&evidence_id, Some(raw.id.clone()), tool_request, outcome);
            let mut content = context::observation_content(&observation, &config.limits, remaining);
            if let Some(note) = &verification_note {
                let bounded: String = note.chars().take(512).collect();
                content.push_str(&format!("\n[verification: {bounded}]"));
            }
            progress.stats.observation_bytes += content.len() as u64;
            let activity = observation.activity_label();
            let reference = observation.reference();
            if let Some(previous) = last_observation.get(&key) {
                if *previous == content {
                    progress.stats.duplicate_calls += 1;
                    return progress
                        .finish(
                            events,
                            AgentStopReason::NoProgress(format!(
                                "the same tool call returned unchanged output ({reference})"
                            )),
                            None,
                        )
                        .await;
                }
            }
            last_observation.insert(key, content.clone());
            group.push(AgentMessage::ToolResult {
                call_id: raw.id.clone(),
                content,
            });
            progress.observations.push(observation);
            emit(
                events,
                AgentEvent::ToolFinished {
                    call_id: raw.id.clone(),
                    activity,
                    evidence_id,
                },
            )
            .await;
        }
        conversation.push_group(group);
    }
}

/// How one application attempt ended.
enum ApplyStep {
    Report(Box<edit::ApplyReport>),
    Cancelled,
    Deadline,
}

/// Apply the reviewed subset, cancellable and deadline-bounded.
async fn apply_approved(
    scope: &Arc<AuthorizedScope>,
    proposal: &edit::EditProposal,
    answer: &edit::PatchReviewAnswer,
    cancel: &watch::Receiver<bool>,
    deadline: Option<tokio::time::Instant>,
) -> ApplyStep {
    let apply_token = Cancellation::new();
    let token_for_apply = apply_token.clone();
    let scope_for_apply = Arc::clone(scope);
    let proposal_for_apply = proposal.clone();
    let answer_for_apply = answer.clone();
    let applying = tokio::task::spawn_blocking(move || {
        edit::apply(
            &scope_for_apply,
            &proposal_for_apply,
            &answer_for_apply,
            &token_for_apply,
        )
    });
    let mut cancel_apply = cancel.clone();
    tokio::select! {
        biased;
        _ = cancel_apply.changed() => {
            apply_token.cancel();
            ApplyStep::Cancelled
        }
        _ = until_deadline(deadline) => {
            apply_token.cancel();
            ApplyStep::Deadline
        }
        result = applying => match result {
            Ok(report) => ApplyStep::Report(Box::new(report)),
            Err(error) => ApplyStep::Report(Box::new(edit::ApplyReport::failed(
                proposal.proposal_id.clone(),
                ToolFailure::Io { path: None, message: format!("apply task failed: {error}") },
            ))),
        },
    }
}

fn verification_update(event: VerificationStageEvent) -> VerificationUpdate {
    match event {
        VerificationStageEvent::Preparing => VerificationUpdate::Preparing,
        VerificationStageEvent::ApprovalNeeded(approval) => {
            VerificationUpdate::ApprovalNeeded(approval)
        }
        VerificationStageEvent::StageStarted { capability } => {
            VerificationUpdate::StageStarted(capability)
        }
        VerificationStageEvent::StageFinished(result) => VerificationUpdate::StageFinished(result),
        VerificationStageEvent::CleaningUp => VerificationUpdate::CleaningUp,
    }
}

fn verification_failure(error: &VerificationError) -> Option<VerificationFailureKind> {
    match error {
        VerificationError::Toolchain(_) => Some(VerificationFailureKind::MissingToolchain),
        VerificationError::UnsupportedProject(_) => {
            Some(VerificationFailureKind::UnsupportedProject)
        }
        VerificationError::Cancelled => Some(VerificationFailureKind::Cancelled),
        VerificationError::Snapshot(_)
        | VerificationError::Limit(_)
        | VerificationError::UnsupportedCapability(_) => Some(VerificationFailureKind::Incomplete),
        VerificationError::NoCapabilities => None,
    }
}

/// Stage the snapshot, ask the owner about each exact program through the
/// gate, run them, and return a typed report. Progress reaches the client
/// through the agent event channel as it happens.
#[allow(clippy::too_many_arguments)]
async fn verify_proposal(
    verification: &mut VerificationRun,
    scope: &Arc<AuthorizedScope>,
    proposal: &edit::EditProposal,
    selected: &[usize],
    requested: &[VerificationCapability],
    cancel: watch::Receiver<bool>,
    events: &mut Sender<AgentEvent>,
) -> VerificationReport {
    let finish = |report: VerificationReport| VerificationUpdate::Finished(Box::new(report));
    let Some(verifier) = verification.session.verifier.clone() else {
        let outcome = if verification.session.unavailable.is_some() {
            VerificationOutcome::ToolchainUnavailable
        } else {
            VerificationOutcome::NotRequested
        };
        let failure = (outcome == VerificationOutcome::ToolchainUnavailable)
            .then_some(VerificationFailureKind::MissingToolchain);
        let report = VerificationReport::unavailable(
            outcome,
            failure,
            verification
                .session
                .unavailable
                .clone()
                .unwrap_or_else(|| String::from("verification is not configured for this run")),
        );
        emit(
            events,
            AgentEvent::Verification(Box::new(finish(report.clone()))),
        )
        .await;
        return report;
    };

    // Preparation is cancellable: the watcher cancels the token the snapshot
    // builder checks per file.
    let token = Cancellation::new();
    let token_for_watch = token.clone();
    let mut cancel_watch = cancel.clone();
    let watcher = tokio::spawn(async move {
        let _ = cancel_watch.changed().await;
        token_for_watch.cancel();
    });
    let verifier_for_task = verifier.clone();
    let scope_for_task = Arc::clone(scope);
    let proposal_for_task = proposal.clone();
    let selected_for_task = selected.to_vec();
    let requested_for_task = requested.to_vec();
    let prepared = tokio::task::spawn_blocking(move || {
        verifier_for_task.prepare(
            &scope_for_task,
            &proposal_for_task,
            &selected_for_task,
            &requested_for_task,
            &SnapshotLimits::defaults(),
            &token,
        )
    })
    .await;
    watcher.abort();
    let prepared = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(error)) => {
            let report = VerificationReport::unavailable(
                error.outcome(),
                verification_failure(&error),
                error.to_string(),
            );
            emit(
                events,
                AgentEvent::Verification(Box::new(finish(report.clone()))),
            )
            .await;
            return report;
        }
        Err(error) => {
            let report = VerificationReport::unavailable(
                VerificationOutcome::Incomplete,
                Some(VerificationFailureKind::Infrastructure),
                format!("snapshot preparation task failed: {error}"),
            );
            emit(
                events,
                AgentEvent::Verification(Box::new(finish(report.clone()))),
            )
            .await;
            return report;
        }
    };

    // Relay engine progress into the agent's event stream without blocking
    // the verification thread.
    let (progress_tx, mut progress_rx) =
        tokio::sync::mpsc::unbounded_channel::<VerificationStageEvent>();
    let forward_events = events.clone();
    let forwarder = tokio::spawn(async move {
        while let Some(stage_event) = progress_rx.recv().await {
            let update = verification_update(stage_event);
            if forward_events
                .send(AgentEvent::Verification(Box::new(update)))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let mut on_event = move |stage_event: VerificationStageEvent| {
        let _ = progress_tx.send(stage_event);
    };
    let evidence = verifier
        .run(prepared, &mut verification.gate, cancel, &mut on_event)
        .await;
    drop(on_event);
    forwarder.await.ok();
    let report = VerificationReport::from_evidence(evidence);
    emit(
        events,
        AgentEvent::Verification(Box::new(finish(report.clone()))),
    )
    .await;
    report
}

/// Redacted run record suitable for a local receipt or journal.
pub fn run_receipt(outcome: &AgentOutcome, profile: &ProviderProfile) -> String {
    format!(
        "run={} provider={} protocol={} state={} stop={} requests={} tools={} repairs={} obs_bytes={} evidence=[{}]",
        outcome.run_id,
        profile.name,
        profile.capabilities.decision_protocol().label(),
        outcome.state.label(),
        outcome.stop.label(),
        outcome.stats.requests,
        outcome.stats.tool_calls,
        outcome.stats.repairs,
        outcome.stats.observation_bytes,
        outcome
            .observations
            .iter()
            .map(|observation| observation.evidence_id.clone())
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// Whether a tool outcome would be worth retrying with different arguments.
pub fn retryable(outcome: &ToolOutcome) -> bool {
    matches!(outcome.status, ToolStatus::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_explicit_and_ordered() {
        let limits = AgentLimits::defaults();
        assert_eq!(limits.max_tool_calls, 10);
        assert_eq!(limits.max_requests, 12);
        assert_eq!(limits.max_repairs, 2);
        assert!(limits.reserved_answer_bytes < limits.max_context_bytes);
        assert!(limits.deadline.is_some());
        let compact = AgentLimits::compact();
        assert!(compact.max_requests < limits.max_requests);
    }

    #[test]
    fn state_labels_and_terminals_are_complete() {
        for state in [
            AgentState::Idle,
            AgentState::Preparing,
            AgentState::WaitingForProvider,
            AgentState::ReceivingDecision,
            AgentState::AwaitingAuthorization,
            AgentState::AwaitingPatchReview,
            AgentState::ExecutingTool,
            AgentState::ReceivingObservation,
            AgentState::GeneratingAnswer,
            AgentState::Completed,
            AgentState::Cancelled,
            AgentState::Failed,
            AgentState::BudgetExhausted,
        ] {
            assert!(!state.label().is_empty());
        }
        assert!(AgentState::Completed.is_terminal());
        assert!(!AgentState::ExecutingTool.is_terminal());
    }

    #[test]
    fn outcome_summary_and_receipt_are_content_free() {
        let outcome = AgentOutcome {
            run_id: String::from("run-1"),
            state: AgentState::Completed,
            stop: AgentStopReason::Completed,
            answer: None,
            observations: Vec::new(),
            stats: AgentStats {
                requests: 2,
                tool_calls: 1,
                ..AgentStats::default()
            },
            partial_text: String::new(),
        };
        let summary = outcome.summary();
        assert!(summary.contains("completed"));
        let receipt = run_receipt(&outcome, &ProviderProfile::subq_savant_1_4());
        assert!(receipt.contains("run=run-1"));
        assert!(receipt.contains("requests=2"));
        assert!(!receipt.contains('\n'));
    }
}
