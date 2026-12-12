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

use crate::chat::{apply_sse_chunk, Message, SseEvent};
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
}

/// One incremental item from the stream.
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
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        match std::str::from_utf8(&self.pending) {
            Ok(text) => {
                let text = text.to_string();
                self.pending.clear();
                text
            }
            Err(error) => {
                let valid = error.valid_up_to();
                let text = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
                self.pending.drain(..valid);
                text
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct AsyncSubqTransport {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    effort: String,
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
            policy,
        }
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

    /// Send one streaming request.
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
        if *cancel.borrow() {
            return Err(ProviderError::Cancelled);
        }
        let request = self
            .client
            .post(&self.endpoint)
            .bearer_auth(key)
            .json(&self.body_json(messages, true));

        // Phase 1: connection and response headers.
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

        let overall = tokio::time::sleep(self.policy.overall);
        tokio::pin!(overall);
        let mut response = response;

        if !is_stream {
            // Non-streaming fallback: read the whole body, still cancellable.
            let body = tokio::select! {
                biased;
                _ = cancel.changed() => return Err(ProviderError::Cancelled),
                _ = &mut overall => return Err(ProviderError::Timeout),
                result = response.text() => match result {
                    Ok(body) => body,
                    Err(error) => return Err(ProviderError::Network(error.to_string())),
                },
            };
            let text = crate::chat::parse_chat_reply(&body)?;
            send_event(events, StreamEvent::Delta(text), &mut cancel).await?;
            if let Some(usage) = usage_from_body(&body) {
                send_event(events, StreamEvent::Usage(usage), &mut cancel).await?;
            }
            return Ok(());
        }

        // Phase 2: stream the body, with inactivity and overall deadlines.
        let mut parser_buffer = String::new();
        let mut utf8 = Utf8Stream::default();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.changed() => return Err(ProviderError::Cancelled),
                _ = &mut overall => return Err(ProviderError::Timeout),
                result = tokio::time::timeout(self.policy.inactivity, response.chunk()) => {
                    match result {
                        Err(_) => return Err(ProviderError::Timeout),
                        Ok(Err(error)) => {
                            if cancel.has_changed().unwrap_or(false) {
                                return Err(ProviderError::Cancelled);
                            }
                            return Err(ProviderError::Network(error.to_string()));
                        }
                        Ok(Ok(None)) => break,
                        Ok(Ok(Some(bytes))) => bytes,
                    }
                }
            };
            let text = utf8.push(&chunk);
            if text.is_empty() {
                continue;
            }
            for event in apply_sse_chunk(&mut parser_buffer, &text) {
                match event {
                    SseEvent::Content(delta) => {
                        send_event(events, StreamEvent::Delta(delta), &mut cancel).await?
                    }
                    SseEvent::Usage(usage) => {
                        send_event(events, StreamEvent::Usage(usage), &mut cancel).await?
                    }
                    SseEvent::Done => return Ok(()),
                    SseEvent::Truncated => return Err(ProviderError::Truncated),
                    SseEvent::Ignore => {}
                }
            }
        }
        Ok(())
    }
}

/// Forward one event with backpressure that cancellation can interrupt.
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
}
