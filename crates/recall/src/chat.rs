//! Free-form Savant conversation.
//!
//! Chat messages are plain text with their own history, kept separate from
//! the fixture's structured decision parser. No model call happens at startup,
//! and there is no silent fixture fallback: offline mode is always announced.

use crate::auth::{AuthState, CredentialStatus, SaveChoice};
use crate::fixture::CaseId;
use crate::provider::{ProviderError, DEFAULT_EFFORT, DEFAULT_MODEL, SUBQ_ENDPOINT};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

/// Conversation history, independent of the decision fixture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    pub history: Vec<Message>,
}

impl Session {
    pub fn push_user(&mut self, text: &str) {
        self.history.push(Message {
            role: Role::User,
            content: text.to_string(),
        });
    }

    pub fn push_assistant(&mut self, text: &str) {
        self.history.push(Message {
            role: Role::Assistant,
            content: text.to_string(),
        });
    }

    pub fn clear(&mut self) {
        self.history.clear();
    }

    pub fn turns(&self) -> usize {
        self.history.iter().filter(|m| m.role == Role::User).count()
    }
}

/// A model reply. `streamed` means the text was already written to the sink
/// as it arrived, so the caller must not print it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatReply {
    pub text: String,
    pub streamed: bool,
    /// Provider-reported usage, when the provider actually returned it.
    pub usage: crate::provider::Usage,
}

impl ChatReply {
    /// Usage only when at least one field was measured; never a zero default
    /// presented as data.
    pub fn usage_nonempty(&self) -> Option<crate::provider::Usage> {
        let usage = &self.usage;
        if usage.prompt_tokens.is_some()
            || usage.completion_tokens.is_some()
            || usage.total_tokens.is_some()
            || usage.cached_tokens.is_some()
        {
            Some(usage.clone())
        } else {
            None
        }
    }
}

pub trait ChatTransport {
    /// Send the whole history, writing incremental text to `sink` when the
    /// transport streams. `cancel` is checked before and after the call; an
    /// in-flight HTTP request cannot be aborted synchronously, so a cancelled
    /// response is discarded rather than retried.
    fn send(
        &mut self,
        messages: &[Message],
        key: Option<&str>,
        cancel: &AtomicBool,
        sink: &mut dyn Write,
    ) -> Result<ChatReply, ProviderError>;
}

/// One parsed server-sent event from a streaming Chat Completions response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    Content(String),
    Done,
    /// The provider marked this choice finished (any reason but `length`).
    Finished,
    Truncated,
    /// Provider-reported usage from the final frame.
    Usage(crate::provider::Usage),
    /// One fragment of a streamed tool call, keyed by its index. Arguments
    /// arrive as string pieces and must be accumulated before use.
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    Ignore,
}

/// Consume one raw chunk and return every complete event it finishes.
///
/// Handles frames split across chunks, several events per chunk, keep-alives,
/// `[DONE]`, and `finish_reason: length`. Malformed data lines are ignored
/// rather than trusted.
pub fn apply_sse_chunk(buffer: &mut String, chunk: &str) -> Vec<SseEvent> {
    buffer.push_str(chunk);
    // Frames end with a blank line, whose line ending may be LF, CRLF or CR.
    // Normalize to LF so a frame split across chunks still terminates. A
    // trailing CR may be the first half of a CRLF split across chunks, so it
    // is held back until more bytes arrive.
    if buffer.contains('\r') {
        let hold = buffer.ends_with('\r');
        let end = buffer.len() - usize::from(hold);
        let normalized = buffer[..end].replace("\r\n", "\n").replace('\r', "\n");
        buffer.clear();
        buffer.push_str(&normalized);
        if hold {
            buffer.push('\r');
        }
    }
    let mut events = Vec::new();
    while let Some(end) = buffer.find("\n\n") {
        let frame: String = buffer.drain(..end + 2).collect();
        // Per the SSE format one event's `data:` may span several lines; they
        // belong to one payload and are concatenated before parsing.
        let mut data_lines: Vec<&str> = Vec::new();
        for line in frame.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            data_lines.push(data.strip_prefix(' ').unwrap_or(data));
        }
        if data_lines.is_empty() {
            continue;
        }
        let data = data_lines.join("\n");
        let data = data.trim();
        if data == "[DONE]" {
            events.push(SseEvent::Done);
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(usage) = value.get("usage") {
            if !usage.is_null() {
                if let Ok(usage) = serde_json::from_value::<crate::provider::Usage>(usage.clone()) {
                    events.push(SseEvent::Usage(usage));
                }
            }
        }
        let Some(choice) = value.get("choices").and_then(|choices| choices.get(0)) else {
            events.push(SseEvent::Ignore);
            continue;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(|r| r.as_str()) {
            if reason == "length" {
                events.push(SseEvent::Truncated);
                continue;
            }
            events.push(SseEvent::Finished);
        }
        let delta = choice.get("delta");
        if let Some(tool_calls) = delta
            .and_then(|delta| delta.get("tool_calls"))
            .and_then(|calls| calls.as_array())
        {
            for call in tool_calls {
                let index = call.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                let id = call
                    .get("id")
                    .and_then(|id| id.as_str())
                    .map(str::to_string);
                let name = call
                    .get("function")
                    .and_then(|function| function.get("name"))
                    .and_then(|name| name.as_str())
                    .map(str::to_string);
                let arguments = call
                    .get("function")
                    .and_then(|function| function.get("arguments"))
                    .and_then(|arguments| arguments.as_str())
                    .unwrap_or("")
                    .to_string();
                events.push(SseEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                });
            }
        }
        match delta
            .and_then(|delta| delta.get("content"))
            .and_then(|content| content.as_str())
        {
            Some(text) if !text.is_empty() => events.push(SseEvent::Content(text.to_string())),
            _ => events.push(SseEvent::Ignore),
        }
    }
    events
}

/// Direct SubQ chat adapter. Reuses the endpoint, model and receipt discipline
/// of the decision adapter but sends ordinary messages.
#[derive(Debug)]
pub struct SubqChatTransport {
    endpoint: String,
    timeout: Duration,
    model: String,
    effort: String,
}

impl SubqChatTransport {
    pub fn new(timeout: Duration) -> Self {
        Self {
            endpoint: SUBQ_ENDPOINT.to_string(),
            timeout,
            model: DEFAULT_MODEL.to_string(),
            effort: DEFAULT_EFFORT.to_string(),
        }
    }

    pub fn default_timeout() -> Self {
        Self::new(Duration::from_secs(120))
    }

    /// Explicit endpoint, for local test servers and future proxies.
    pub fn with_endpoint(endpoint: &str, timeout: Duration) -> Self {
        let mut transport = Self::new(timeout);
        transport.endpoint = endpoint.to_string();
        transport
    }

    /// The request body: ordinary chat messages, no structured-output schema.
    pub fn body_json(&self, messages: &[Message]) -> serde_json::Value {
        let messages: Vec<serde_json::Value> = messages
            .iter()
            .map(|message| {
                serde_json::json!({ "role": message.role.label(), "content": message.content })
            })
            .collect();
        serde_json::json!({
            "model": self.model,
            "reasoning_effort": self.effort,
            "messages": messages
        })
    }

    /// Streaming variant of the body.
    pub fn streaming_body_json(&self, messages: &[Message]) -> serde_json::Value {
        let mut body = self.body_json(messages);
        body["stream"] = serde_json::Value::Bool(true);
        // Ask for usage in the final frame; it is shown only if returned.
        body["stream_options"] = serde_json::json!({ "include_usage": true });
        body
    }
}

impl ChatTransport for SubqChatTransport {
    fn send(
        &mut self,
        messages: &[Message],
        key: Option<&str>,
        cancel: &AtomicBool,
        sink: &mut dyn Write,
    ) -> Result<ChatReply, ProviderError> {
        use std::io::Read;
        if cancel.load(Ordering::SeqCst) {
            return Err(ProviderError::Cancelled);
        }
        let key = key.ok_or(ProviderError::MissingKey)?;
        // The engine-owned sensitive-data policy applies to plain chat too,
        // not only to the decision transport.
        for message in messages {
            crate::privacy::check(&message.content)?;
        }
        let started = std::time::Instant::now();
        // Cancellation is checked between reads and on any read failure so a
        // cancelled request is never reported as a network error. Truly
        // aborting a blocked read needs the async transport (dedicated PR).
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let mut response = client
            .post(&self.endpoint)
            .bearer_auth(key)
            .json(&self.streaming_body_json(messages))
            .send()
            .map_err(|error| {
                if error.is_timeout() {
                    ProviderError::Timeout
                } else {
                    ProviderError::Network(error.to_string())
                }
            })?;
        match response.status().as_u16() {
            200 => {
                let mut buffer = String::new();
                let mut full = String::new();
                let mut streamed = false;
                let mut usage = crate::provider::Usage::default();
                let mut bytes = [0u8; 4096];
                loop {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(ProviderError::Cancelled);
                    }
                    let read = match response.read(&mut bytes) {
                        Ok(read) => read,
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                            ) =>
                        {
                            if cancel.load(Ordering::SeqCst) {
                                return Err(ProviderError::Cancelled);
                            }
                            if started.elapsed() >= self.timeout {
                                return Err(ProviderError::Timeout);
                            }
                            // Stalled stream: keep polling until data,
                            // cancellation or the overall deadline.
                            continue;
                        }
                        Err(error) => {
                            if cancel.load(Ordering::SeqCst) {
                                return Err(ProviderError::Cancelled);
                            }
                            return Err(ProviderError::Network(error.to_string()));
                        }
                    };
                    if read == 0 {
                        break;
                    }
                    let chunk = String::from_utf8_lossy(&bytes[..read]);
                    for event in apply_sse_chunk(&mut buffer, &chunk) {
                        match event {
                            SseEvent::Content(text) => {
                                full.push_str(&text);
                                streamed = true;
                                write!(sink, "{text}")
                                    .and_then(|_| sink.flush())
                                    .map_err(|error| ProviderError::Network(error.to_string()))?;
                            }
                            SseEvent::Done => {
                                return Ok(ChatReply {
                                    text: full,
                                    streamed,
                                    usage,
                                })
                            }
                            SseEvent::Truncated => return Err(ProviderError::Truncated),
                            SseEvent::Usage(reported) => usage = reported,
                            SseEvent::Finished
                            | SseEvent::ToolCallDelta { .. }
                            | SseEvent::Ignore => {}
                        }
                    }
                }
                if cancel.load(Ordering::SeqCst) {
                    return Err(ProviderError::Cancelled);
                }
                if streamed {
                    Ok(ChatReply {
                        text: full,
                        streamed,
                        usage,
                    })
                } else {
                    // The provider answered with a plain JSON body.
                    let plain_usage = serde_json::from_str::<serde_json::Value>(&buffer)
                        .ok()
                        .and_then(|value| value.get("usage").cloned())
                        .and_then(|usage| serde_json::from_value(usage).ok())
                        .unwrap_or_default();
                    parse_chat_reply(&buffer).map(|text| ChatReply {
                        text,
                        streamed: false,
                        usage: plain_usage,
                    })
                }
            }
            401 | 403 => Err(ProviderError::Unauthorized),
            429 => Err(ProviderError::Throttled),
            other => Err(ProviderError::ServerError(other)),
        }
    }
}

/// Parse an ordinary Chat Completions reply. Truncation surfaces as
/// `Truncated` so partial output is never presented as a full answer.
pub fn parse_chat_reply(body: &str) -> Result<String, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::MalformedJson(error.to_string()))?;
    let choice = value
        .get("choices")
        .and_then(|choices| choices.get(0))
        .ok_or_else(|| ProviderError::MalformedJson(String::from("no choices")))?;
    if choice.get("finish_reason").and_then(|r| r.as_str()) == Some("length") {
        return Err(ProviderError::Truncated);
    }
    choice
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(|content| content.as_str())
        .map(str::to_string)
        .ok_or_else(|| ProviderError::MalformedJson(String::from("no message content")))
}

/// Scripted chat transport for offline sessions and tests.
#[derive(Debug, Default)]
pub struct FakeChatTransport {
    pub replies: VecDeque<Result<String, ProviderError>>,
    pub calls: u32,
    pub seen: Vec<Vec<Message>>,
    /// When set, flips the cancel flag during the next send.
    pub cancel_next: bool,
}

impl FakeChatTransport {
    pub fn new(replies: Vec<Result<String, ProviderError>>) -> Self {
        Self {
            replies: replies.into(),
            calls: 0,
            seen: Vec::new(),
            cancel_next: false,
        }
    }

    pub fn reply(text: &str) -> Self {
        Self::new(vec![Ok(text.to_string())])
    }
}

impl ChatTransport for FakeChatTransport {
    fn send(
        &mut self,
        messages: &[Message],
        key: Option<&str>,
        cancel: &AtomicBool,
        _sink: &mut dyn Write,
    ) -> Result<ChatReply, ProviderError> {
        if key.is_none() {
            return Err(ProviderError::MissingKey);
        }
        self.calls += 1;
        self.seen.push(messages.to_vec());
        if self.cancel_next {
            cancel.store(true, Ordering::SeqCst);
        }
        self.replies
            .pop_front()
            .unwrap_or(Err(ProviderError::InvalidDecision(String::from(
                "no scripted reply",
            ))))
            .map(|text| ChatReply {
                text,
                streamed: false,
                usage: crate::provider::Usage::default(),
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOptions {
    pub interactive: bool,
    pub case: CaseId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExit {
    Quit,
    EndOfInput,
}

/// Run one chat session over injected streams so it can be tested without a
/// terminal. `read_key` performs the real no-echo prompt in production and is
/// injected in tests. Returns when the user quits or input ends.
pub fn run_session<R: BufRead, W: Write>(
    input: &mut R,
    output: &mut W,
    auth: &mut AuthState,
    chat: &mut dyn ChatTransport,
    cancel: &AtomicBool,
    options: &SessionOptions,
    read_key: &mut dyn FnMut(&mut W) -> Result<Option<String>, String>,
) -> SessionExit {
    let mut session = Session::default();
    let mut announced = false;
    let project = std::env::current_dir()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| String::from("."));
    let _ = writeln!(output, "Recall v{}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        output,
        "model: {} | connection: {} | project: {}",
        DEFAULT_MODEL,
        if auth.key().is_some() {
            "SubQ"
        } else {
            "offline"
        },
        project
    );
    let _ = writeln!(
        output,
        "tips: /help for commands | Ctrl+C cancels a request | /quit exits"
    );

    if options.interactive && auth.status() == CredentialStatus::Absent {
        let _ = writeln!(output, "1) Connect SubQ\n2) Explore offline demo\n3) Quit");
        let mut choice = String::new();
        if input.read_line(&mut choice).is_err() {
            return SessionExit::EndOfInput;
        }
        match choice.trim() {
            "1" => {
                if let Err(error) = connect(auth, input, output, read_key) {
                    let _ = writeln!(output, "login failed: {error}");
                }
            }
            "2" => {
                let _ = writeln!(output, "{}", crate::demo::render_report());
                let _ = writeln!(
                    output,
                    "This was the offline fixture demo. Start the session again to chat."
                );
                return SessionExit::Quit;
            }
            _ => return SessionExit::Quit,
        }
    } else if auth.status() == CredentialStatus::Absent {
        let _ = writeln!(
            output,
            "No credential available in a non-interactive session. Set SUBQ_API_KEY or run interactively."
        );
        return SessionExit::Quit;
    }

    loop {
        if options.interactive {
            let _ = write!(output, "recall> ");
            let _ = output.flush();
        }
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) => {
                let _ = writeln!(output);
                return SessionExit::EndOfInput;
            }
            Ok(_) => {}
            Err(_) => return SessionExit::EndOfInput,
        }
        let line = line.trim();
        match classify_plain_input(line) {
            PlainInput::Empty => continue,
            PlainInput::Local { name, argument } => {
                if !argument.is_empty() {
                    let _ = writeln!(output, "usage: {name} takes no arguments");
                    continue;
                }
                match name {
                    "/quit" | "/exit" => return SessionExit::Quit,
                    "/help" => {
                        let _ = writeln!(output, "{PLAIN_HELP}");
                    }
                    "/status" => {
                        let _ = writeln!(
                            output,
                            "credential: {}\nstore: {} · model: {} · history: {} messages",
                            auth.status().label(),
                            auth.store_label(),
                            DEFAULT_MODEL,
                            session.history.len()
                        );
                    }
                    "/clear" => {
                        session.clear();
                        let _ = writeln!(output, "conversation cleared");
                    }
                    "/login" => {
                        if !options.interactive {
                            let _ = writeln!(output, "login requires an interactive terminal");
                            continue;
                        }
                        if let Err(error) = connect(auth, input, output, read_key) {
                            let _ = writeln!(output, "login failed: {error}");
                        }
                    }
                    "/logout" => match auth.logout() {
                        Ok(()) => {
                            let _ = writeln!(
                                output,
                                "local credential forgotten (no remote revocation was attempted)"
                            );
                        }
                        Err(error) => {
                            let _ = writeln!(output, "logout error: {error}");
                        }
                    },
                    "/demo" => {
                        let _ = writeln!(output, "{}", crate::demo::render_report());
                        let _ = writeln!(
                            output,
                            "This was the offline fixture demo, not a model answer."
                        );
                    }
                    _ => {}
                }
            }
            // A command that belongs to the full-screen workspace is answered
            // here, locally: it never becomes provider-bound text.
            PlainInput::TuiOnly { name } => {
                let _ = writeln!(
                    output,
                    "{name} is available in the full-screen workspace. Run `recall tui` (or `recall chat` on a terminal) for commands, history and approvals. /help lists the plain-session commands."
                );
            }
            PlainInput::Unknown { name } => {
                let _ = writeln!(
                    output,
                    "Unknown command {name}. /help lists the plain-session commands. To send a message that starts with '/', begin it with '//'."
                );
            }
            PlainInput::Literal(text) | PlainInput::Message(text) => {
                send_plain_message(
                    text,
                    &mut session,
                    auth,
                    chat,
                    cancel,
                    output,
                    &mut announced,
                );
            }
        }
    }
}

/// The plain session's own commands. The full-screen workspace has more;
/// [`classify_plain_input`] answers those locally instead of sending them.
const PLAIN_COMMANDS: [&str; 8] = [
    "/quit", "/exit", "/help", "/status", "/clear", "/login", "/logout", "/demo",
];

const PLAIN_HELP: &str = "/login connect a SubQ key · /status credential and connection · /logout forget the local credential
/clear clear the conversation · /demo offline fixture demo · /help this list · /quit exit (/exit is an alias)
Anything else is sent to the model with the conversation history.
Commands of the full-screen workspace (/history, /new, /chats, /atlas, ...) are answered locally, never sent.
A message starting with '//' is sent literally: '//x' sends '/x'.";

/// What one plain-session input line means. Slash-prefixed input is never
/// provider-bound: it is either a local command, a known workspace-only
/// command, an unknown command or an explicitly escaped literal message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlainInput<'a> {
    Empty,
    Local { name: &'a str, argument: &'a str },
    TuiOnly { name: &'a str },
    Unknown { name: &'a str },
    Literal(&'a str),
    Message(&'a str),
}

fn classify_plain_input(line: &str) -> PlainInput<'_> {
    if line.is_empty() {
        return PlainInput::Empty;
    }
    // The explicit escape: '//x' is the ordinary message '/x'.
    if line.starts_with("//") {
        return PlainInput::Literal(&line[1..]);
    }
    if !line.starts_with('/') {
        return PlainInput::Message(line);
    }
    let (name, argument) = match line.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim()),
        None => (line, ""),
    };
    if PLAIN_COMMANDS.contains(&name) {
        return PlainInput::Local { name, argument };
    }
    if crate::tui::commands::find(name).is_some() {
        return PlainInput::TuiOnly { name };
    }
    PlainInput::Unknown { name }
}

/// Send one ordinary message and print the outcome. Shared by typed text and
/// escaped literal text so both obey the same privacy and history rules.
fn send_plain_message<W: Write>(
    text: &str,
    session: &mut Session,
    auth: &mut AuthState,
    chat: &mut dyn ChatTransport,
    cancel: &AtomicBool,
    output: &mut W,
    announced: &mut bool,
) {
    let Some(key) = auth.key().map(str::to_string) else {
        let _ = writeln!(
            output,
            "No usable credential ({}). Use /login or set SUBQ_API_KEY.",
            auth.status().label()
        );
        return;
    };
    // A credential-like paste is refused before it is sent or kept in
    // history; the warning names the category, not the value.
    if let Some(found) = crate::privacy::find(text) {
        let _ = writeln!(
            output,
            "This message looks like it contains a {}. It was not sent and not kept in history. Remove the credential or use /login.",
            found.kind.label()
        );
        return;
    }
    if !*announced {
        let _ = writeln!(
            output,
            "Sending the conversation ({} messages) to {} at api.subq.ai. Only conversation text is sent; no repository files are uploaded.",
            session.history.len() + 1,
            DEFAULT_MODEL
        );
        *announced = true;
    }
    session.push_user(text);
    cancel.store(false, Ordering::SeqCst);
    let result = chat.send(&session.history, Some(&key), cancel, output);
    let outcome = result.as_ref().map(|_| ()).map_err(|error| error.clone());
    auth.record_provider_result(&outcome);
    match result {
        Ok(_) if cancel.load(Ordering::SeqCst) => {
            let _ = writeln!(output, "[cancelled: response discarded]");
        }
        Ok(reply) => {
            session.push_assistant(&reply.text);
            if reply.streamed {
                let _ = writeln!(output);
            } else {
                let _ = writeln!(output, "{}", reply.text);
            }
        }
        Err(ProviderError::Truncated) => {
            let _ = writeln!(
                output,
                "The reply was truncated; partial output was discarded. The conversation history is unchanged."
            );
        }
        Err(error) => {
            let _ = writeln!(
                output,
                "Request failed: {error}. History kept; nothing was retried."
            );
        }
    }
}

/// Read a key with no echo and store it. The save choice is read from the
/// session's own input stream so redirected input is never prompted.
fn connect<R: BufRead, W: Write>(
    auth: &mut AuthState,
    input: &mut R,
    output: &mut W,
    read_key: &mut dyn FnMut(&mut W) -> Result<Option<String>, String>,
) -> Result<(), String> {
    let Some(key) = read_key(output)? else {
        let _ = writeln!(output, "No key entered; nothing changed.");
        return Ok(());
    };
    let _ = writeln!(
        output,
        "Key received (it is never echoed or stored in plaintext)."
    );
    let save = if auth.is_persistent() {
        let _ = writeln!(
            output,
            "Save this key? 1) Save in {}  2) Use once [1/2]",
            auth.store_label()
        );
        let mut choice = String::new();
        input
            .read_line(&mut choice)
            .map_err(|_| String::from("could not read the choice"))?;
        if choice.trim() == "1" {
            SaveChoice::Save
        } else {
            SaveChoice::Once
        }
    } else {
        let _ = writeln!(
            output,
            "No OS credential store is available; the key is kept for this session only."
        );
        SaveChoice::Once
    };
    auth.login(&key, save)
}

/// Production key prompt: no echo, never parsed as chat.
pub fn prompt_key<W: Write>(_output: &mut W) -> Result<Option<String>, String> {
    let key = rpassword::prompt_password("SubQ API key (input hidden): ")
        .map_err(|_| String::from("could not read the key"))?;
    if key.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(key))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::FakeStore;
    use std::io::Cursor;
    use std::sync::atomic::AtomicBool;

    const SENTINEL: &str = "sentinel-secret-9f2a";

    fn options(interactive: bool) -> SessionOptions {
        SessionOptions {
            interactive,
            case: CaseId::A,
        }
    }

    fn run(
        input: &str,
        auth: &mut AuthState,
        chat: &mut dyn ChatTransport,
        interactive: bool,
    ) -> (SessionExit, String) {
        let cancel = AtomicBool::new(false);
        let mut reader = Cursor::new(input.as_bytes().to_vec());
        let mut output: Vec<u8> = Vec::new();
        let mut read_key = |_out: &mut Vec<u8>| Ok(Some(String::from(SENTINEL)));
        let exit = run_session(
            &mut reader,
            &mut output,
            auth,
            chat,
            &cancel,
            &options(interactive),
            &mut read_key,
        );
        (exit, String::from_utf8(output).expect("utf-8"))
    }

    #[test]
    fn no_model_call_on_startup() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("hello");
        let (exit, output) = run("/quit\n", &mut auth, &mut chat, true);
        assert_eq!(exit, SessionExit::Quit);
        assert_eq!(chat.calls, 0);
        assert!(output.contains("connection: SubQ"));
    }

    #[test]
    fn two_turns_with_a_correction_keep_history() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::new(vec![
            Ok(String::from("first answer")),
            Ok(String::from("second answer")),
        ]);
        let (_, output) = run(
            "explain the export\nactually use the renewal rule\n/quit\n",
            &mut auth,
            &mut chat,
            true,
        );
        assert_eq!(chat.calls, 2);
        assert_eq!(
            chat.seen[1].len(),
            3,
            "second request carries the correction"
        );
        assert_eq!(chat.seen[1][2].content, "actually use the renewal rule");
        assert!(output.contains("first answer"));
        assert!(output.contains("second answer"));
    }

    #[test]
    fn clear_resets_history() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::new(vec![Ok(String::from("a")), Ok(String::from("b"))]);
        run("one\n/clear\ntwo\n/quit\n", &mut auth, &mut chat, true);
        assert_eq!(
            chat.seen[1].len(),
            1,
            "history after /clear has one message"
        );
    }

    #[test]
    fn a_credential_paste_is_refused_and_never_kept_in_history() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let key = crate::privacy::synthetic_test_key();
        let input = format!("here is {key}\n/status\n/quit\n");
        let (_, output) = run(&input, &mut auth, &mut chat, true);
        assert_eq!(chat.calls, 0, "nothing was sent");
        assert!(output.contains("not sent and not kept"), "{output}");
        assert!(output.contains("history: 0 messages"), "{output}");
        assert!(!output.contains(&key), "{output}");
    }

    #[test]
    fn a_credential_is_refused_before_the_blocking_transport_opens_a_request() {
        let mut transport = SubqChatTransport::with_endpoint(
            "http://127.0.0.1:1/v1/chat/completions",
            Duration::from_secs(1),
        );
        let cancel = AtomicBool::new(false);
        let mut sink: Vec<u8> = Vec::new();
        let messages = vec![Message {
            role: Role::User,
            content: format!("use {}", crate::privacy::synthetic_test_key()),
        }];
        let error = transport
            .send(&messages, Some("placeholder"), &cancel, &mut sink)
            .unwrap_err();
        assert!(matches!(error, ProviderError::SecretInRequest(_)));
    }

    #[test]
    fn no_key_means_no_model_call_and_a_notice() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (_, output) = run("/logout\nhello\n/quit\n", &mut auth, &mut chat, true);
        assert_eq!(chat.calls, 0);
        assert!(output.contains("No usable credential"));
    }

    #[test]
    fn non_interactive_without_key_exits_without_blocking() {
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (exit, output) = run("", &mut auth, &mut chat, false);
        assert_eq!(exit, SessionExit::Quit);
        assert!(output.contains("non-interactive"));
        assert!(!output.contains("1) Connect SubQ"));
        assert_eq!(chat.calls, 0);
    }

    #[test]
    fn truncated_reply_is_discarded_and_history_unchanged() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::new(vec![Err(ProviderError::Truncated)]);
        let (_, output) = run("hello\n/status\n/quit\n", &mut auth, &mut chat, true);
        assert!(output.contains("truncated"));
        assert!(
            output.contains("history: 1 messages"),
            "only the user message remains"
        );
    }

    #[test]
    fn rate_limit_keeps_the_key_but_auth_failure_stops_use() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::new(vec![
            Err(ProviderError::Throttled),
            Ok(String::from("recovered")),
            Err(ProviderError::Unauthorized),
        ]);
        let (_, output) = run("one\ntwo\nthree\nfour\n/quit\n", &mut auth, &mut chat, true);
        assert_eq!(chat.calls, 3, "rejected key is not reused");
        assert!(output.contains("recovered"));
        assert!(output.contains("credential rejected"));
    }

    #[test]
    fn cancelled_response_is_discarded() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("should not be shown");
        chat.cancel_next = true;
        let (_, output) = run("hello\n/status\n/quit\n", &mut auth, &mut chat, true);
        assert!(output.contains("[cancelled: response discarded]"));
        assert!(!output.contains("should not be shown"));
        assert!(output.contains("history: 1 messages"));
    }

    #[test]
    fn menu_connect_saves_the_key_through_the_store() {
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let mut chat = FakeChatTransport::reply("hi");
        let (exit, output) = run("1\n1\n/status\n/quit\n", &mut auth, &mut chat, true);
        assert_eq!(exit, SessionExit::Quit);
        assert!(output.contains("credential present"));
        assert!(auth.key().is_some());
    }

    #[test]
    fn menu_offline_demo_is_labeled_and_exits() {
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (exit, output) = run("2\n", &mut auth, &mut chat, true);
        assert_eq!(exit, SessionExit::Quit);
        assert!(output.contains("offline fixtures"));
        assert_eq!(chat.calls, 0);
    }

    #[test]
    fn menu_quit_changes_nothing() {
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (exit, _) = run("3\n", &mut auth, &mut chat, true);
        assert_eq!(exit, SessionExit::Quit);
        assert_eq!(auth.status(), CredentialStatus::Absent);
        assert_eq!(chat.calls, 0);
    }

    #[test]
    fn eof_exits_cleanly() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (exit, _) = run("", &mut auth, &mut chat, true);
        assert_eq!(exit, SessionExit::EndOfInput);
    }

    #[test]
    fn key_never_appears_in_session_output() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::new(vec![Err(ProviderError::Unauthorized)]);
        let (_, output) = run("hello\n/status\n/quit\n", &mut auth, &mut chat, true);
        assert!(!output.contains(SENTINEL));
    }

    #[test]
    fn chat_reply_parser_rejects_truncation_and_garbage() {
        let ok = r#"{"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}]}"#;
        assert_eq!(parse_chat_reply(ok).unwrap(), "hello");
        let truncated = r#"{"choices":[{"message":{"content":"hel"},"finish_reason":"length"}]}"#;
        assert_eq!(
            parse_chat_reply(truncated).unwrap_err(),
            ProviderError::Truncated
        );
        assert!(matches!(
            parse_chat_reply("<html>"),
            Err(ProviderError::MalformedJson(_))
        ));
    }

    #[test]
    fn chat_body_is_plain_messages_without_schema() {
        let transport = SubqChatTransport::default_timeout();
        let body = transport.body_json(&[
            Message {
                role: Role::User,
                content: String::from("hi"),
            },
            Message {
                role: Role::Assistant,
                content: String::from("hello"),
            },
        ]);
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert!(body.get("response_format").is_none());
    }

    #[test]
    fn sse_parser_handles_split_frames_and_done() {
        let mut buffer = String::new();
        assert_eq!(
            apply_sse_chunk(
                &mut buffer,
                "data: {\"choices\":[{\"delta\":{\"content\":\"hel"
            ),
            Vec::<SseEvent>::new(),
            "an incomplete frame emits nothing"
        );
        let events = apply_sse_chunk(
            &mut buffer,
            "lo\"},\"finish_reason\":null}]}\n\ndata: [DONE]\n\n",
        );
        assert_eq!(
            events,
            vec![SseEvent::Content(String::from("hello")), SseEvent::Done]
        );
    }

    #[test]
    fn sse_parser_reports_truncation_and_ignores_noise() {
        let mut buffer = String::new();
        let events = apply_sse_chunk(
            &mut buffer,
            ": keep-alive\n\ndata: not-json\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        );
        assert_eq!(events, vec![SseEvent::Truncated]);
    }

    #[test]
    fn sse_parser_ignores_role_only_deltas() {
        let mut buffer = String::new();
        let events = apply_sse_chunk(
            &mut buffer,
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
        );
        assert_eq!(events, vec![SseEvent::Ignore]);
    }

    #[test]
    fn sse_parser_accumulates_tool_call_fragments() {
        let mut buffer = String::new();
        let first = apply_sse_chunk(
            &mut buffer,
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read_project_file\",\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        );
        assert_eq!(
            first,
            vec![
                SseEvent::ToolCallDelta {
                    index: 0,
                    id: Some(String::from("call_a")),
                    name: Some(String::from("read_project_file")),
                    arguments: String::from("{\"path\":"),
                },
                SseEvent::Ignore,
            ]
        );
        let second = apply_sse_chunk(
            &mut buffer,
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
        );
        assert_eq!(
            second,
            vec![
                SseEvent::Finished,
                SseEvent::ToolCallDelta {
                    index: 0,
                    id: None,
                    name: None,
                    arguments: String::from("\"a.rs\"}"),
                },
                SseEvent::Ignore,
                SseEvent::Done,
            ]
        );
    }

    #[test]
    fn sse_parser_accepts_crlf_frames_split_across_chunks() {
        let mut buffer = String::new();
        // A frame whose blank line uses CRLF, split exactly between CR and LF.
        let events = apply_sse_chunk(
            &mut buffer,
            "data: {\"choices\":[{\"delta\":{\"content\":\"one\"},\"finish_reason\":null}]}\r",
        );
        assert!(events.is_empty(), "the frame is not finished yet");
        let events = apply_sse_chunk(&mut buffer, "\n\r\ndata: [DONE]\r\n\r\n");
        assert_eq!(
            events,
            vec![SseEvent::Content(String::from("one")), SseEvent::Done]
        );
    }

    #[test]
    fn sse_parser_joins_multiline_data_fields() {
        let mut buffer = String::new();
        let events = apply_sse_chunk(
            &mut buffer,
            "data: {\"choices\":[{\"delta\":\ndata: {\"content\":\"joined\"},\"finish_reason\":\"stop\"}]}\n\n",
        );
        assert_eq!(
            events,
            vec![
                SseEvent::Finished,
                SseEvent::Content(String::from("joined"))
            ]
        );
    }

    #[test]
    fn sse_parser_reports_a_finished_choice_separately_from_length() {
        let mut buffer = String::new();
        let events = apply_sse_chunk(
            &mut buffer,
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        );
        assert_eq!(events, vec![SseEvent::Finished, SseEvent::Ignore]);
    }

    #[test]
    fn streaming_body_requests_a_stream() {
        let transport = SubqChatTransport::default_timeout();
        let body = transport.streaming_body_json(&[Message {
            role: Role::User,
            content: String::from("hi"),
        }]);
        assert_eq!(body["stream"], true);
        assert!(transport.body_json(&[]).get("stream").is_none());
    }

    #[test]
    fn sign_in_confirms_receipt_without_echoing_the_key() {
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (_, output) = run(
            "1\n1\n/status\n/quit\n",
            &mut auth,
            &mut FakeChatTransport::reply("unused"),
            true,
        );
        assert!(output.contains("Key received"));
        assert!(!output.contains(SENTINEL));
    }

    #[test]
    fn workspace_commands_are_answered_locally_never_sent() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (exit, output) = run(
            "/history\n/new\n/chats\n/rename renamed\n/atlas stats\n/quit\n",
            &mut auth,
            &mut chat,
            true,
        );
        assert_eq!(exit, SessionExit::Quit);
        assert_eq!(chat.calls, 0, "no workspace command reaches the model");
        assert!(output.contains("full-screen workspace"), "{output}");
        assert!(output.contains("/history"), "{output}");
    }

    #[test]
    fn unknown_slash_commands_stay_local() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (_, output) = run("/frobnicate now\n/quit\n", &mut auth, &mut chat, true);
        assert_eq!(chat.calls, 0);
        assert!(output.contains("Unknown command /frobnicate"), "{output}");
        assert!(output.contains("'//'"), "{output}");
    }

    #[test]
    fn double_slash_sends_a_literal_slash_message() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("ok");
        run(
            "//history is important here\n/quit\n",
            &mut auth,
            &mut chat,
            true,
        );
        assert_eq!(chat.calls, 1);
        assert_eq!(chat.seen[0][0].content, "/history is important here");
    }

    #[test]
    fn local_command_arguments_are_validated() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("answer");
        let (_, output) = run(
            "hello\n/clear please\n/status\n/quit now\n/quit\n",
            &mut auth,
            &mut chat,
            true,
        );
        assert_eq!(chat.calls, 1);
        assert!(
            output.contains("usage: /clear takes no arguments"),
            "{output}"
        );
        assert!(
            output.contains("history: 2 messages"),
            "nothing was cleared"
        );
        assert!(
            output.contains("usage: /quit takes no arguments"),
            "{output}"
        );
    }

    #[test]
    fn plain_help_lists_every_plain_command_and_no_workspace_claim() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (_, output) = run("/help\n/quit\n", &mut auth, &mut chat, true);
        for command in PLAIN_COMMANDS {
            assert!(output.contains(command), "{command} missing: {output}");
        }
        assert!(output.contains("full-screen workspace"), "{output}");
        assert_eq!(chat.calls, 0);
    }

    #[test]
    fn the_demo_command_runs_locally() {
        let mut auth = AuthState::with_fake(FakeStore::with(SENTINEL), None);
        let mut chat = FakeChatTransport::reply("unused");
        let (_, output) = run("/demo\n/quit\n", &mut auth, &mut chat, true);
        assert_eq!(chat.calls, 0);
        assert!(output.contains("offline fixtures"), "{output}");
    }
}
