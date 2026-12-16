//! Asynchronous, genuinely cancellable SubQ transport.
//!
//! The blocking transport can only stop consuming a response; it cannot
//! interrupt a blocked read. This module runs on Tokio and cancels by
//! dropping the in-flight request or response future, which closes the
//! connection. Each request owns its cancellation channel - a flag is never
//! shared across request generations.
//!
//! Cancellation is local: it stops the client from consuming the response.
//! It does not guarantee that the provider has stopped generating or billing,
//! unless the provider explicitly says so.
//!
//! Both the plain chat stream and the agent stream share one SSE reader
//! ([`SseStream`]); they differ only in how parsed events are mapped.

use crate::agent::capabilities::ProviderProfile;
use crate::agent::context::AgentMessage;
use crate::agent::decision::RawToolCall;
use crate::agent::{AgentEvent, AgentModelReply, AgentModelRequest, AgentTransport};
use crate::chat::{apply_sse_chunk, parse_chat_reply, Message, SseEvent};
use crate::provider::{ProviderError, Usage, DEFAULT_EFFORT, DEFAULT_MODEL, SUBQ_ENDPOINT};
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tokio::sync::watch;

/// Separate, explicit time budgets. Long-context requests are expected to be
/// slow; only a stalled stream should hit the inactivity limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutPolicy {
    /// TCP/TLS connection establishment.
    pub connect: Duration,
    /// Until response headers arrive.
    pub first_response: Duration,
    /// Maximum gap between meaningful bytes once streaming.
    pub inactivity: Duration,
    /// Hard ceiling for the whole request.
    pub overall: Duration,
    /// How long shutdown may wait for tasks.
    pub shutdown: Duration,
}

impl TimeoutPolicy {
    pub fn defaults() -> Self {
        Self {
            connect: Duration::from_secs(10),
            first_response: Duration::from_secs(120),
            inactivity: Duration::from_secs(120),
            overall: Duration::from_secs(900),
            shutdown: Duration::from_secs(2),
        }
    }

    /// Short budgets for tests; never used in production defaults.
    pub fn fast() -> Self {
        Self {
            connect: Duration::from_millis(500),
            first_response: Duration::from_millis(400),
            inactivity: Duration::from_millis(300),
            overall: Duration::from_secs(3),
            shutdown: Duration::from_millis(500),
        }
    }

    /// Generous budgets for tests whose subject is content, ordering or
    /// cancellation rather than the timeout itself. A loaded scheduler must
    /// not turn them into timeout tests; the timeout behavior has its own
    /// strict tests on [`Self::fast`].
    pub fn test() -> Self {
        Self {
            connect: Duration::from_secs(10),
            first_response: Duration::from_secs(10),
            inactivity: Duration::from_secs(10),
            overall: Duration::from_secs(60),
            shutdown: Duration::from_secs(2),
        }
    }
}

/// One incremental item from the chat stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    Delta(String),
    Usage(Usage),
}

/// Incremental UTF-8 decoder: TCP chunks may split a multibyte character.
#[derive(Debug, Default)]
pub struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    /// Append raw bytes, returning every complete UTF-8 prefix.
    ///
    /// An incomplete trailing sequence is kept for the next chunk. Genuinely
    /// invalid bytes are replaced and dropped, so one bad byte can never
    /// poison every later chunk.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    text.push_str(
                        std::str::from_utf8(&self.pending[..valid]).expect("validated prefix"),
                    );
                    match error.error_len() {
                        Some(invalid) => {
                            text.push(char::REPLACEMENT_CHARACTER);
                            self.pending.drain(..valid + invalid);
                        }
                        None => {
                            self.pending.drain(..valid);
                            break;
                        }
                    }
                }
            }
        }
        text
    }
}

#[derive(Debug, Clone)]
pub struct AsyncSubqTransport {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    effort: String,
    profile: ProviderProfile,
    pub policy: TimeoutPolicy,
}

impl AsyncSubqTransport {
    pub fn new(policy: TimeoutPolicy) -> Self {
        Self::with_endpoint(SUBQ_ENDPOINT, policy)
    }

    pub fn with_endpoint(endpoint: &str, policy: TimeoutPolicy) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(policy.connect)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("static client configuration is valid");
        Self {
            client,
            endpoint: endpoint.to_string(),
            model: DEFAULT_MODEL.to_string(),
            effort: DEFAULT_EFFORT.to_string(),
            profile: ProviderProfile::subq_savant_1_4(),
            policy,
        }
    }

    /// The declared capabilities of this adapter.
    pub fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    pub fn body_json(&self, messages: &[Message], stream: bool) -> serde_json::Value {
        let messages: Vec<serde_json::Value> = messages
            .iter()
            .map(|message| {
                serde_json::json!({ "role": message.role.label(), "content": message.content })
            })
            .collect();
        let mut body = serde_json::json!({
            "model": self.model,
            "reasoning_effort": self.effort,
            "messages": messages
        });
        if stream {
            body["stream"] = serde_json::Value::Bool(true);
            body["stream_options"] = serde_json::json!({ "include_usage": true });
        }
        body
    }

    /// The agent request body: native function tools when the profile
    /// supports them, plus a session-scoped cache key when it caches.
    pub fn agent_body_json(&self, request: &AgentModelRequest) -> serde_json::Value {
        let messages: Vec<serde_json::Value> =
            request.messages.iter().map(agent_message_json).collect();
        let mut body = serde_json::json!({
            "model": self.model,
            "reasoning_effort": self.effort,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true }
        });
        if self.profile.capabilities.native_tool_calling && !request.tools.is_empty() {
            body["tools"] = serde_json::Value::Array(
                request
                    .tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "type": "function",
                            "function": {
                                "name": tool.name,
                                "description": tool.description,
                                "parameters": tool.parameters,
                                "strict": true
                            }
                        })
                    })
                    .collect(),
            );
            body["tool_choice"] = serde_json::json!("auto");
        }
        if self.profile.capabilities.prompt_caching {
            if let Some(key) = &request.cache_key {
                body["prompt_cache_key"] = serde_json::json!(key);
            }
        }
        body
    }

    /// Open the endpoint and return either a streaming reader or the plain
    /// body. The HTTP and timeout handling is shared by every caller.
    async fn open(
        &self,
        body: &serde_json::Value,
        key: &str,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Opened, ProviderError> {
        if *cancel.borrow() {
            return Err(ProviderError::Cancelled);
        }
        let request = self.client.post(&self.endpoint).bearer_auth(key).json(body);
        let response = tokio::select! {
            biased;
            _ = cancel.changed() => return Err(ProviderError::Cancelled),
            result = tokio::time::timeout(self.policy.first_response, request.send()) => {
                match result {
                    Err(_) => return Err(ProviderError::Timeout),
                    Ok(Err(error)) => {
                        if error.is_connect() || error.is_timeout() {
                            return Err(ProviderError::Timeout);
                        }
                        return Err(ProviderError::Network(error.to_string()));
                    }
                    Ok(Ok(response)) => response,
                }
            }
        };
        match response.status().as_u16() {
            200 => {}
            401 | 403 => return Err(ProviderError::Unauthorized),
            429 => return Err(ProviderError::Throttled),
            other => return Err(ProviderError::ServerError(other)),
        }
        let is_stream = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.contains("text/event-stream"))
            .unwrap_or(false);
        if !is_stream {
            let body = tokio::select! {
                biased;
                _ = cancel.changed() => return Err(ProviderError::Cancelled),
                _ = tokio::time::sleep(self.policy.overall) => return Err(ProviderError::Timeout),
                result = response.text() => match result {
                    Ok(body) => body,
                    Err(error) => return Err(ProviderError::Network(error.to_string())),
                },
            };
            return Ok(Opened::Plain(body));
        }
        Ok(Opened::Sse(SseStream {
            response,
            parser_buffer: String::new(),
            utf8: Utf8Stream::default(),
            pending: std::collections::VecDeque::new(),
            deadline: tokio::time::Instant::now() + self.policy.overall,
            inactivity: self.policy.inactivity,
        }))
    }

    /// Send one streaming chat request.
    ///
    /// `cancel` is this request's own channel; a sent value (or a dropped
    /// sender) aborts the request or response future, closing the connection.
    /// Deltas are forwarded through `events`, whose bounded capacity provides
    /// backpressure that cancellation can interrupt.
    pub async fn stream(
        &self,
        messages: &[Message],
        key: &str,
        mut cancel: watch::Receiver<bool>,
        events: &mut Sender<StreamEvent>,
    ) -> Result<(), ProviderError> {
        // The same engine-owned policy as the blocking transport: nothing
        // credential-like leaves the process, whatever surface produced it.
        for message in messages {
            crate::privacy::check(&message.content)?;
        }
        let body = self.body_json(messages, true);
        match self.open(&body, key, cancel.clone()).await? {
            Opened::Plain(body) => {
                let text = parse_chat_reply(&body)?;
                send_event(events, StreamEvent::Delta(text), &mut cancel).await?;
                if let Some(usage) = usage_from_body(&body) {
                    send_event(events, StreamEvent::Usage(usage), &mut cancel).await?;
                }
                Ok(())
            }
            Opened::Sse(mut sse) => {
                let mut saw_finish = false;
                loop {
                    match sse.next(&mut cancel).await? {
                        None => {
                            // A stream that ended without the provider's
                            // terminal marker is incomplete, never success.
                            if !saw_finish {
                                return Err(ProviderError::Truncated);
                            }
                            return Ok(());
                        }
                        Some(SseEvent::Content(delta)) => {
                            send_event(events, StreamEvent::Delta(delta), &mut cancel).await?
                        }
                        Some(SseEvent::Usage(usage)) => {
                            send_event(events, StreamEvent::Usage(usage), &mut cancel).await?
                        }
                        Some(SseEvent::Finished) => saw_finish = true,
                        Some(SseEvent::Done) => return Ok(()),
                        Some(SseEvent::Truncated) => return Err(ProviderError::Truncated),
                        Some(_) => {}
                    }
                }
            }
        }
    }

    /// Send one agent request, accumulating streamed tool-call fragments and
    /// forwarding answer text. A tool proposal is only returned after the
    /// stream completed, never from a partial frame.
    pub async fn stream_agent(
        &self,
        request: &AgentModelRequest,
        key: &str,
        mut cancel: watch::Receiver<bool>,
        events: &mut Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError> {
        // Every provider-bound message is checked, including tool results
        // (project observations) and the model's own tool arguments.
        check_agent_messages(&request.messages)?;
        let body = self.agent_body_json(request);
        let mut accumulator = ToolCallAccumulator::default();
        let mut usage = Usage::default();
        let mut content = String::new();
        match self.open(&body, key, cancel.clone()).await? {
            Opened::Plain(body) => {
                let value: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|error| ProviderError::MalformedJson(error.to_string()))?;
                let choice = value
                    .get("choices")
                    .and_then(|choices| choices.get(0))
                    .ok_or_else(|| ProviderError::MalformedJson(String::from("no choices")))?;
                if choice.get("finish_reason").and_then(|r| r.as_str()) == Some("length") {
                    return Err(ProviderError::Truncated);
                }
                let message = choice
                    .get("message")
                    .ok_or_else(|| ProviderError::MalformedJson(String::from("no message")))?;
                content = message
                    .get("content")
                    .and_then(|content| content.as_str())
                    .unwrap_or("")
                    .to_string();
                let tool_calls = native_tool_calls(message)?;
                usage = value
                    .get("usage")
                    .cloned()
                    .and_then(|usage| serde_json::from_value(usage).ok())
                    .unwrap_or_default();
                if !content.is_empty() {
                    send_agent_event(
                        events,
                        AgentEvent::AnswerDelta(content.clone()),
                        &mut cancel,
                    )
                    .await?;
                }
                Ok(AgentModelReply {
                    content,
                    tool_calls,
                    finish_reason: choice
                        .get("finish_reason")
                        .and_then(|reason| reason.as_str())
                        .map(str::to_string),
                    usage,
                })
            }
            Opened::Sse(mut sse) => {
                let mut saw_done = false;
                let mut saw_finish = false;
                // Coalesced content-free progress per tool-call index:
                // (whether the name was reported, last reported byte count).
                let mut reported: std::collections::BTreeMap<usize, (bool, usize)> =
                    std::collections::BTreeMap::new();
                loop {
                    match sse.next(&mut cancel).await? {
                        None => break,
                        Some(SseEvent::Done) => {
                            saw_done = true;
                            break;
                        }
                        Some(SseEvent::Finished) => saw_finish = true,
                        Some(SseEvent::Truncated) => return Err(ProviderError::Truncated),
                        Some(SseEvent::Usage(reported)) => usage = reported,
                        Some(SseEvent::Content(delta)) => {
                            content.push_str(&delta);
                            send_agent_event(events, AgentEvent::AnswerDelta(delta), &mut cancel)
                                .await?;
                        }
                        Some(SseEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments,
                        }) => {
                            accumulator.push(index, id, name, &arguments);
                            let (name, argument_bytes) = accumulator.progress(index);
                            let entry = reported.entry(index).or_insert((false, 0));
                            let name_is_new = name.is_some() && !entry.0;
                            let grew_enough = argument_bytes >= entry.1 + TOOL_DELTA_STEP_BYTES;
                            if name_is_new || grew_enough {
                                entry.0 |= name.is_some();
                                entry.1 = argument_bytes;
                                send_agent_event(
                                    events,
                                    AgentEvent::ToolDelta {
                                        index,
                                        name: name.map(str::to_string),
                                        argument_bytes,
                                    },
                                    &mut cancel,
                                )
                                .await?;
                            }
                        }
                        Some(SseEvent::Ignore) => {}
                    }
                }
                let tool_calls = accumulator.finish()?;
                if !saw_done && !saw_finish {
                    // The stream ended without the provider's terminal
                    // marker: a cut reply is never a completed answer, and a
                    // tool proposal from it is never executed.
                    return Err(ProviderError::Truncated);
                }
                Ok(AgentModelReply {
                    content,
                    tool_calls,
                    finish_reason: None,
                    usage,
                })
            }
        }
    }
}

/// The SubQ agent adapter: the shared transport plus the runtime credential.
pub struct SubqAgentTransport {
    transport: AsyncSubqTransport,
    key: String,
    profile: ProviderProfile,
}

impl SubqAgentTransport {
    pub fn new(transport: AsyncSubqTransport, key: String) -> Self {
        let profile = transport.profile().clone();
        Self {
            transport,
            key,
            profile,
        }
    }
}

impl std::fmt::Debug for SubqAgentTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubqAgentTransport")
            .field("profile", &self.profile.name)
            .field("key", &"<redacted>")
            .finish()
    }
}

impl AgentTransport for SubqAgentTransport {
    fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    async fn complete(
        &self,
        request: &AgentModelRequest,
        cancel: watch::Receiver<bool>,
        events: &mut Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError> {
        self.transport
            .stream_agent(request, &self.key, cancel, events)
            .await
    }
}

/// Refuse a provider-bound conversation carrying a credential-like value.
fn check_agent_messages(messages: &[AgentMessage]) -> Result<(), ProviderError> {
    for message in messages {
        match message {
            AgentMessage::System(text)
            | AgentMessage::User(text)
            | AgentMessage::Assistant(text) => crate::privacy::check(text)?,
            AgentMessage::AssistantToolCalls { content, calls } => {
                if let Some(content) = content {
                    crate::privacy::check(content)?;
                }
                for call in calls {
                    crate::privacy::check(&call.arguments)?;
                }
            }
            AgentMessage::ToolResult { content, .. } => crate::privacy::check(content)?,
        }
    }
    Ok(())
}

/// Serialize one neutral message into the documented Chat Completions shape.
pub fn agent_message_json(message: &AgentMessage) -> serde_json::Value {
    match message {
        AgentMessage::System(text) => serde_json::json!({ "role": "system", "content": text }),
        AgentMessage::User(text) => serde_json::json!({ "role": "user", "content": text }),
        AgentMessage::Assistant(text) => {
            serde_json::json!({ "role": "assistant", "content": text })
        }
        AgentMessage::AssistantToolCalls { content, calls } => serde_json::json!({
            "role": "assistant",
            "content": content,
            "tool_calls": calls
                .iter()
                .map(|call| serde_json::json!({
                    "id": call.id,
                    "type": "function",
                    "function": { "name": call.name, "arguments": call.arguments }
                }))
                .collect::<Vec<_>>()
        }),
        AgentMessage::ToolResult { call_id, content } => serde_json::json!({
            "role": "tool",
            "tool_call_id": call_id,
            "content": content
        }),
    }
}

fn native_tool_calls(message: &serde_json::Value) -> Result<Vec<RawToolCall>, ProviderError> {
    let Some(calls) = message.get("tool_calls").and_then(|calls| calls.as_array()) else {
        return Ok(Vec::new());
    };
    calls
        .iter()
        .map(|call| {
            let id = call.get("id").and_then(|id| id.as_str()).ok_or_else(|| {
                ProviderError::InvalidDecision(String::from("tool call without an id"))
            })?;
            let function = call.get("function").ok_or_else(|| {
                ProviderError::InvalidDecision(String::from("tool call without a function"))
            })?;
            let name = function
                .get("name")
                .and_then(|name| name.as_str())
                .ok_or_else(|| {
                    ProviderError::InvalidDecision(String::from("tool call without a name"))
                })?;
            let arguments = function
                .get("arguments")
                .and_then(|arguments| arguments.as_str())
                .unwrap_or("")
                .to_string();
            Ok(RawToolCall {
                id: id.to_string(),
                name: name.to_string(),
                arguments,
            })
        })
        .collect()
}

/// Accumulates streamed tool-call fragments by index.
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    calls: std::collections::BTreeMap<usize, PartialToolCall>,
}

/// Minimum growth of accumulated argument bytes between two content-free
/// progress events, so a long tool call cannot flood the event queue.
pub const TOOL_DELTA_STEP_BYTES: usize = 512;

#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    pub fn push(
        &mut self,
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: &str,
    ) {
        let call = self.calls.entry(index).or_default();
        if let Some(id) = id {
            call.id = id;
        }
        if let Some(name) = name {
            call.name.push_str(&name);
        }
        call.arguments.push_str(arguments);
    }

    /// Content-free progress for one index: the tool name once it is known
    /// and how many argument bytes have accumulated. Never the arguments.
    pub fn progress(&self, index: usize) -> (Option<&str>, usize) {
        match self.calls.get(&index) {
            Some(call) => (
                (!call.name.is_empty()).then_some(call.name.as_str()),
                call.arguments.len(),
            ),
            None => (None, 0),
        }
    }

    /// Complete calls in index order. Missing identity is an incomplete
    /// proposal, not an executable one.
    pub fn finish(self) -> Result<Vec<RawToolCall>, ProviderError> {
        let mut calls = Vec::with_capacity(self.calls.len());
        for (index, call) in self.calls {
            if call.id.is_empty() || call.name.is_empty() {
                return Err(ProviderError::InvalidDecision(format!(
                    "streamed tool call {index} was incomplete"
                )));
            }
            calls.push(RawToolCall {
                id: call.id,
                name: call.name,
                arguments: call.arguments,
            });
        }
        Ok(calls)
    }
}

/// A response body already opened: either an SSE reader or the plain JSON.
enum Opened {
    Sse(SseStream),
    Plain(String),
}

/// Incremental SSE reader over one open response.
struct SseStream {
    response: reqwest::Response,
    parser_buffer: String,
    utf8: Utf8Stream,
    pending: std::collections::VecDeque<SseEvent>,
    deadline: tokio::time::Instant,
    inactivity: Duration,
}

impl SseStream {
    /// Next parsed event, `None` at end of stream. Enforces the inactivity and
    /// overall deadlines and this request's cancellation.
    async fn next(
        &mut self,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Option<SseEvent>, ProviderError> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Ok(Some(event));
            }
            let chunk = tokio::select! {
                biased;
                _ = cancel.changed() => return Err(ProviderError::Cancelled),
                _ = tokio::time::sleep_until(self.deadline) => return Err(ProviderError::Timeout),
                result = tokio::time::timeout(self.inactivity, self.response.chunk()) => {
                    match result {
                        Err(_) => return Err(ProviderError::Timeout),
                        Ok(Err(error)) => {
                            if cancel.has_changed().unwrap_or(false) {
                                return Err(ProviderError::Cancelled);
                            }
                            return Err(ProviderError::Network(error.to_string()));
                        }
                        Ok(Ok(None)) => return Ok(None),
                        Ok(Ok(Some(bytes))) => bytes,
                    }
                }
            };
            let text = self.utf8.push(&chunk);
            if text.is_empty() {
                continue;
            }
            self.pending
                .extend(apply_sse_chunk(&mut self.parser_buffer, &text));
        }
    }
}

/// Forward one chat event with backpressure that cancellation can interrupt.
async fn send_event(
    events: &mut Sender<StreamEvent>,
    event: StreamEvent,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), ProviderError> {
    tokio::select! {
        biased;
        _ = cancel.changed() => Err(ProviderError::Cancelled),
        result = events.send(event) => result.map_err(|_| ProviderError::Cancelled),
    }
}

/// Forward one agent event with the same cancellation guarantee.
async fn send_agent_event(
    events: &mut Sender<AgentEvent>,
    event: AgentEvent,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), ProviderError> {
    tokio::select! {
        biased;
        _ = cancel.changed() => Err(ProviderError::Cancelled),
        result = events.send(event) => result.map_err(|_| ProviderError::Cancelled),
    }
}

fn usage_from_body(body: &str) -> Option<Usage> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("usage").cloned())
        .and_then(|usage| serde_json::from_value(usage).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_stream_reassembles_split_multibyte_characters() {
        let bytes = "∞".as_bytes(); // e2 88 9e
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.push(&bytes[..1]), "");
        assert_eq!(stream.push(&bytes[1..2]), "");
        assert_eq!(stream.push(&bytes[2..]), "∞");
    }

    #[test]
    fn utf8_stream_keeps_ascii_and_complete_text() {
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.push(b"hello "), "hello ");
        assert_eq!(stream.push("dünya".as_bytes()), "dünya");
    }

    #[test]
    fn utf8_stream_recovers_after_genuinely_invalid_bytes() {
        let mut stream = Utf8Stream::default();
        // One invalid byte is replaced and dropped - never kept forever, which
        // would silently swallow every later chunk.
        assert_eq!(
            stream.push(&[0xFF, b'o', b'k']),
            "\u{FFFD}ok",
            "the invalid byte is replaced, later text preserved"
        );
        assert_eq!(stream.push(b" later"), " later");
        // A genuinely incomplete tail is still held for the next chunk.
        let bytes = "∞".as_bytes();
        assert_eq!(stream.push(&bytes[..2]), "");
        assert_eq!(stream.push(&bytes[2..]), "∞");
    }

    #[test]
    fn timeout_policies_are_explicit_and_ordered() {
        let defaults = TimeoutPolicy::defaults();
        assert!(defaults.connect < defaults.first_response);
        assert!(defaults.inactivity <= defaults.overall);
        assert!(defaults.shutdown < defaults.overall);
        let fast = TimeoutPolicy::fast();
        assert!(fast.overall < defaults.overall);
    }

    #[test]
    fn streaming_body_requests_usage_and_plain_does_not() {
        let transport = AsyncSubqTransport::with_endpoint(
            "http://127.0.0.1:1/v1/chat/completions",
            TimeoutPolicy::fast(),
        );
        let messages = vec![Message {
            role: crate::chat::Role::User,
            content: String::from("hi"),
        }];
        let streaming = transport.body_json(&messages, true);
        assert_eq!(streaming["stream"], true);
        assert!(streaming.get("stream_options").is_some());
        let plain = transport.body_json(&messages, false);
        assert!(plain.get("stream").is_none());
    }

    #[test]
    fn agent_body_declares_strict_native_tools_and_a_cache_key() {
        let transport = AsyncSubqTransport::with_endpoint(
            "http://127.0.0.1:1/v1/chat/completions",
            TimeoutPolicy::fast(),
        );
        let request = AgentModelRequest {
            messages: vec![
                AgentMessage::System(String::from("system")),
                AgentMessage::User(String::from("question")),
            ],
            tools: crate::agent::decision::tool_catalog(),
            cache_key: Some(String::from("recall-run-1")),
        };
        let body = transport.agent_body_json(&request);
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(
            body["tools"].as_array().unwrap().len(),
            crate::agent::decision::tool_catalog().len()
        );
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["strict"], true);
        assert_eq!(body["prompt_cache_key"], "recall-run-1");
        assert_eq!(body["stream"], true);
        assert!(
            body.get("response_format").is_none(),
            "native tools, not a JSON decision"
        );
    }

    #[test]
    fn messages_serialize_to_the_documented_tool_protocol() {
        let assistant = agent_message_json(&AgentMessage::AssistantToolCalls {
            content: None,
            calls: vec![RawToolCall {
                id: String::from("call_a"),
                name: String::from("read_project_file"),
                arguments: String::from(r#"{"path":"a.rs","start_line":null,"end_line":null}"#),
            }],
        });
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["content"], serde_json::Value::Null);
        assert_eq!(assistant["tool_calls"][0]["id"], "call_a");
        assert_eq!(assistant["tool_calls"][0]["type"], "function");
        let tool = agent_message_json(&AgentMessage::ToolResult {
            call_id: String::from("call_a"),
            content: String::from("[E1] read a.rs"),
        });
        assert_eq!(tool["role"], "tool");
        assert_eq!(tool["tool_call_id"], "call_a");
        let user = agent_message_json(&AgentMessage::User(String::from("hi")));
        assert_eq!(user["role"], "user");
    }

    #[test]
    fn tool_call_fragments_accumulate_by_index() {
        let mut accumulator = ToolCallAccumulator::default();
        accumulator.push(
            0,
            Some(String::from("call_a")),
            Some(String::from("read_project_file")),
            "{\"path\":",
        );
        accumulator.push(
            1,
            Some(String::from("call_b")),
            Some(String::from("list_project_files")),
            "{\"path\":null,",
        );
        accumulator.push(0, None, None, "\"a.rs\"}");
        accumulator.push(1, None, None, "\"depth\":null}");
        let calls = accumulator.finish().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_a");
        assert_eq!(calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(calls[1].name, "list_project_files");
    }

    /// A synthetic key with the shape of a real one, assembled at runtime so
    /// the repository itself contains no credential-shaped literal.
    fn synthetic_key() -> String {
        ["sk", "live", "4f9aQ2mZ7bX1cV8nR3tY6uW0pL5kJ2hG9"].join("-")
    }

    #[test]
    fn a_credential_in_chat_messages_is_refused_before_any_request() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // A closed local port: any attempted request fails as a network
            // error, so a policy error proves nothing was sent.
            let transport = AsyncSubqTransport::with_endpoint(
                "http://127.0.0.1:1/v1/chat/completions",
                TimeoutPolicy::fast(),
            );
            let (mut events, _rx) = tokio::sync::mpsc::channel::<StreamEvent>(4);
            let (_cancel_tx, cancel_rx) = watch::channel(false);
            let messages = vec![Message {
                role: crate::chat::Role::User,
                content: format!("use {}", synthetic_key()),
            }];
            let error = transport
                .stream(&messages, "placeholder", cancel_rx, &mut events)
                .await
                .unwrap_err();
            assert!(matches!(error, ProviderError::SecretInRequest(_)));
        });
    }

    #[test]
    fn a_credential_in_a_tool_observation_is_refused_before_any_request() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let transport = AsyncSubqTransport::with_endpoint(
                "http://127.0.0.1:1/v1/chat/completions",
                TimeoutPolicy::fast(),
            );
            let (mut events, _rx) = tokio::sync::mpsc::channel::<AgentEvent>(4);
            let (_cancel_tx, cancel_rx) = watch::channel(false);
            let request = AgentModelRequest {
                messages: vec![
                    AgentMessage::User(String::from("read the config")),
                    AgentMessage::ToolResult {
                        call_id: String::from("call_a"),
                        content: format!("API_KEY={}", synthetic_key()),
                    },
                ],
                tools: Vec::new(),
                cache_key: None,
            };
            let error = transport
                .stream_agent(&request, "placeholder", cancel_rx, &mut events)
                .await
                .unwrap_err();
            assert!(matches!(error, ProviderError::SecretInRequest(_)));
        });
    }

    #[test]
    fn the_agent_message_debug_never_prints_a_credential() {
        let message = AgentMessage::ToolResult {
            call_id: String::from("call_a"),
            content: format!("token {}", synthetic_key()),
        };
        let debug = format!("{message:?}");
        assert!(!debug.contains(&synthetic_key()), "{debug}");
        assert!(debug.contains("[redacted: API key]"), "{debug}");
    }

    #[test]
    fn incomplete_tool_calls_are_not_executable() {
        let mut accumulator = ToolCallAccumulator::default();
        accumulator.push(0, Some(String::from("call_a")), None, "{}");
        assert!(matches!(
            accumulator.finish(),
            Err(ProviderError::InvalidDecision(_))
        ));
        let mut accumulator = ToolCallAccumulator::default();
        accumulator.push(0, None, Some(String::from("read_project_file")), "{}");
        assert!(accumulator.finish().is_err());
    }
}
