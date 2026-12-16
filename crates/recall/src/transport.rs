//! Model transports: a scripted fake for offline tests and a direct SubQ
//! HTTP adapter.
//!
//! Network access is opt-in per call. The direct adapter reads the runtime
//! key from the environment and never logs or stores it.

use crate::provider::{
    check_for_secrets, DecisionRequest, Outcome, ProviderError, RawDecision, Receipt, Usage,
    SUBQ_ENDPOINT,
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub trait Transport {
    fn complete(&mut self, request: &DecisionRequest) -> Result<Outcome, ProviderError>;
}

/// One scripted provider reply.
#[derive(Debug, Clone)]
pub enum Step {
    /// A well-formed Chat Completions body with the given decision JSON.
    Success {
        content: String,
        prompt_tokens: u64,
        completion_tokens: u64,
    },
    /// HTTP-level failures.
    Unauthorized,
    Throttled,
    Timeout,
    ServerError(u16),
    /// 200 with an unparseable body.
    Malformed,
    /// 200 with `finish_reason: length`.
    Truncated,
}

impl Step {
    pub fn success(content: &str) -> Self {
        Step::Success {
            content: content.to_string(),
            prompt_tokens: 42,
            completion_tokens: 7,
        }
    }
}

/// Deterministic transport for tests and the offline CLI. Replies are
/// consumed in order; running out of steps is a test-authoring error.
#[derive(Debug, Clone, Default)]
pub struct FakeTransport {
    steps: VecDeque<Step>,
}

impl FakeTransport {
    pub fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: steps.into(),
        }
    }
}

impl Transport for FakeTransport {
    fn complete(&mut self, _request: &DecisionRequest) -> Result<Outcome, ProviderError> {
        let step = self
            .steps
            .pop_front()
            .expect("FakeTransport ran out of scripted steps");
        match step {
            Step::Success {
                content,
                prompt_tokens,
                completion_tokens,
            } => {
                let body = serde_json::json!({
                    "id": "chatcmpl-fake",
                    "model": "subq-savant-1.4",
                    "choices": [{
                        "message": { "role": "assistant", "content": content },
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": prompt_tokens,
                        "completion_tokens": completion_tokens,
                        "total_tokens": prompt_tokens + completion_tokens
                    }
                });
                let mut outcome = parse_chat_completion(_request, &body.to_string())?;
                outcome.receipt.mode = String::from("offline");
                Ok(outcome)
            }
            Step::Unauthorized => Err(ProviderError::Unauthorized),
            Step::Throttled => Err(ProviderError::Throttled),
            Step::Timeout => Err(ProviderError::Timeout),
            Step::ServerError(status) => Err(ProviderError::ServerError(status)),
            Step::Malformed => parse_chat_completion(_request, "<html>not json</html>"),
            Step::Truncated => {
                let body = serde_json::json!({
                    "id": "chatcmpl-fake",
                    "model": "subq-savant-1.4",
                    "choices": [{
                        "message": { "role": "assistant", "content": "{\"action\":\"reuse\"" },
                        "finish_reason": "length"
                    }],
                    "usage": { "prompt_tokens": 42, "completion_tokens": 9, "total_tokens": 51 }
                });
                parse_chat_completion(_request, &body.to_string())
            }
        }
    }
}

/// Validate a Chat Completions response body into a decision plus receipt.
///
/// Rejects non-JSON bodies, missing choices, truncation, unparseable or
/// semantically invalid decisions, unknown evidence and unknown candidates.
/// Never uses the model's own text as authority for anything beyond the
/// bounded decision fields.
pub fn parse_chat_completion(
    request: &DecisionRequest,
    body: &str,
) -> Result<Outcome, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::MalformedJson(error.to_string()))?;
    let choice = value
        .get("choices")
        .and_then(|choices| choices.get(0))
        .ok_or_else(|| ProviderError::MalformedJson(String::from("no choices")))?;
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|reason| reason.as_str())
        .map(str::to_string);
    if finish_reason.as_deref() == Some("length") {
        return Err(ProviderError::Truncated);
    }
    let content = choice
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(|content| content.as_str())
        .ok_or_else(|| ProviderError::MalformedJson(String::from("no message content")))?;
    let raw: RawDecision = serde_json::from_str(content)
        .map_err(|error| ProviderError::MalformedJson(error.to_string()))?;
    let decision = raw.validate(request)?;
    let usage = value
        .get("usage")
        .and_then(|usage| serde_json::from_value::<Usage>(usage.clone()).ok())
        .unwrap_or_default();
    let receipt = Receipt {
        mode: String::from("live"),
        requested_model: request.model.clone(),
        returned_model: value
            .get("model")
            .and_then(|model| model.as_str())
            .map(str::to_string),
        provider_response_id: value
            .get("id")
            .and_then(|id| id.as_str())
            .map(str::to_string),
        request_count: Some(1),
        usage,
        elapsed_ms: None,
        finish_reason,
        packet_sha256: request.packet_sha256(),
        decision_sha256: Some(decision.sha256()),
        source_ids: request.source_ids(),
        verification: None,
    };
    Ok(Outcome { decision, receipt })
}

/// Direct SubQ adapter over HTTPS.
#[derive(Clone)]
pub struct SubqHttpTransport {
    endpoint: String,
    api_key: String,
    timeout: Duration,
}

impl std::fmt::Debug for SubqHttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubqHttpTransport")
            .field("endpoint", &self.endpoint)
            .field("api_key", &"<redacted>")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl SubqHttpTransport {
    /// Read `SUBQ_API_KEY` from the environment. Error text never includes
    /// the key value.
    pub fn from_env() -> Result<Self, ProviderError> {
        let api_key = std::env::var("SUBQ_API_KEY")
            .ok()
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
            .ok_or(ProviderError::MissingKey)?;
        Ok(Self::new(SUBQ_ENDPOINT, api_key, Duration::from_secs(120)))
    }

    pub fn new(endpoint: &str, api_key: String, timeout: Duration) -> Self {
        Self {
            endpoint: endpoint.to_string(),
            api_key,
            timeout,
        }
    }

    /// A URL is only sent to when it is the configured endpoint. Guards
    /// against redirects or typos pointing at another host.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Transport for SubqHttpTransport {
    fn complete(&mut self, request: &DecisionRequest) -> Result<Outcome, ProviderError> {
        check_for_secrets(&request.user_content)?;
        check_for_secrets(&request.system_prompt)?;
        let started = Instant::now();
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| ProviderError::Network(error.to_string()))?;
        let response = client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(&request.body_json())
            .send()
            .map_err(|error| {
                if error.is_timeout() {
                    ProviderError::Timeout
                } else {
                    ProviderError::Network(error.to_string())
                }
            })?;
        let status = response.status();
        match status.as_u16() {
            200 => {
                let body = response
                    .text()
                    .map_err(|error| ProviderError::Network(error.to_string()))?;
                let mut outcome = parse_chat_completion(request, &body)?;
                outcome.receipt.elapsed_ms = Some(started.elapsed().as_millis());
                Ok(outcome)
            }
            401 | 403 => Err(ProviderError::Unauthorized),
            429 => Err(ProviderError::Throttled),
            other => Err(ProviderError::ServerError(other)),
        }
    }
}

/// Dry-run manifest: exactly what would be sent, with its size, and what is
/// deliberately excluded. Performs no network access.
pub fn dry_run_manifest(request: &DecisionRequest) -> String {
    let body = request.body_json();
    let lines = vec![
        String::from("mode: dry-run (no network access)"),
        format!("endpoint: {SUBQ_ENDPOINT}"),
        format!("requested_model: {}", request.model),
        format!("reasoning_effort: {}", request.reasoning_effort),
        format!("packet_sha256: {}", request.packet_sha256()),
        format!("request_body_bytes: {}", request.body_bytes()),
        format!("source_ids: {}", request.source_ids().join(", ")),
        format!(
            "candidate_tokens: {}",
            request.candidate_tokens().join(", ")
        ),
        String::from("excluded: api key, answer key, case label, expected outcome, rationale"),
        format!(
            "authorization_header_present: {}",
            body.get("Authorization").is_some()
        ),
    ];
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{case, CaseId};

    fn request(id: CaseId) -> DecisionRequest {
        DecisionRequest::from_case(&case(id))
    }

    #[test]
    fn fake_success_yields_a_validated_decision_and_receipt() {
        let mut transport = FakeTransport::new(vec![Step::success(
            r#"{"action":"reuse","candidate":"c1","question":null,"evidence":["T19","T68"]}"#,
        )]);
        let outcome = transport.complete(&request(CaseId::A)).expect("success");
        assert!(matches!(
            outcome.decision,
            crate::provider::Decision::Reuse { .. }
        ));
        assert_eq!(outcome.receipt.mode, "offline");
        assert_eq!(outcome.receipt.request_count, Some(1));
        assert_eq!(outcome.receipt.usage.prompt_tokens, Some(42));
        assert_eq!(outcome.receipt.finish_reason.as_deref(), Some("stop"));
        assert!(outcome.receipt.decision_sha256.is_some());
    }

    #[test]
    fn malformed_body_is_rejected() {
        let mut transport = FakeTransport::new(vec![Step::Malformed]);
        assert!(matches!(
            transport.complete(&request(CaseId::A)),
            Err(ProviderError::MalformedJson(_))
        ));
    }

    #[test]
    fn truncated_response_is_rejected_even_if_content_is_partial_json() {
        let mut transport = FakeTransport::new(vec![Step::Truncated]);
        assert_eq!(
            transport.complete(&request(CaseId::A)).unwrap_err(),
            ProviderError::Truncated
        );
    }

    #[test]
    fn auth_and_throttling_are_distinguished() {
        let mut transport = FakeTransport::new(vec![Step::Unauthorized]);
        assert_eq!(
            transport.complete(&request(CaseId::A)).unwrap_err(),
            ProviderError::Unauthorized
        );
        let mut transport = FakeTransport::new(vec![Step::Throttled]);
        assert_eq!(
            transport.complete(&request(CaseId::A)).unwrap_err(),
            ProviderError::Throttled
        );
    }

    #[test]
    fn timeout_and_server_error_are_distinguished() {
        let mut transport = FakeTransport::new(vec![Step::Timeout]);
        assert_eq!(
            transport.complete(&request(CaseId::A)).unwrap_err(),
            ProviderError::Timeout
        );
        let mut transport = FakeTransport::new(vec![Step::ServerError(503)]);
        assert_eq!(
            transport.complete(&request(CaseId::A)).unwrap_err(),
            ProviderError::ServerError(503)
        );
    }

    #[test]
    fn decision_from_another_snapshot_is_stale() {
        let request_a = request(CaseId::A);
        let mut transport = FakeTransport::new(vec![Step::success(
            r#"{"action":"reuse","candidate":"c1","question":null,"evidence":["T19","T68"]}"#,
        )]);
        let outcome = transport.complete(&request_a).expect("success");
        assert!(outcome.ensure_fresh(&request_a.packet_sha256()).is_ok());
        assert!(matches!(
            outcome.ensure_fresh(&request(CaseId::B).packet_sha256()),
            Err(ProviderError::StaleEvidence { .. })
        ));
    }

    #[test]
    fn receipt_is_sanitized() {
        let mut transport = FakeTransport::new(vec![Step::success(
            r#"{"action":"clarify","candidate":null,"question":"Which signing date?","evidence":["T68"]}"#,
        )]);
        let outcome = transport.complete(&request(CaseId::C)).expect("success");
        let json = outcome.receipt.to_json();
        for forbidden in ["sk-", "Bearer", "question", "Which signing date"] {
            assert!(!json.contains(forbidden), "receipt leaked {forbidden}");
        }
    }

    #[test]
    fn dry_run_manifest_sends_nothing_and_excludes_the_key() {
        let manifest = dry_run_manifest(&request(CaseId::A));
        assert!(manifest.contains("no network access"));
        assert!(manifest.contains("request_body_bytes:"));
        assert!(manifest.contains("authorization_header_present: false"));
        assert!(manifest.contains("excluded: api key"));
    }

    #[test]
    fn secret_bearing_request_never_reaches_the_http_adapter() {
        let mut request = request(CaseId::A);
        // Synthetic key with a real key's shape; the endpoint is unreachable
        // in this test, so any attempt to send would fail with a network
        // error instead of the policy error below.
        request.user_content.push_str(&format!(
            " and use {}",
            crate::privacy::synthetic_test_key()
        ));
        let mut transport = SubqHttpTransport::new(
            "http://127.0.0.1:1/v1/chat/completions",
            String::from("placeholder-not-used"),
            Duration::from_secs(1),
        );
        assert_eq!(
            transport.complete(&request).unwrap_err(),
            ProviderError::SecretInRequest(crate::provider::SecretKind::ApiKey)
        );
    }

    #[test]
    fn ordinary_source_text_with_key_like_words_is_not_refused_as_a_secret() {
        // "risk-", "task-" and short examples must not be refused as secrets.
        // The endpoint is a closed local port, so reaching it fails as a
        // network error - never as a policy refusal, and with no external call.
        let mut request = request(CaseId::A);
        request
            .user_content
            .push_str(" the risk-free path and sk-abc123 example are documentation");
        let mut transport = SubqHttpTransport::new(
            "http://127.0.0.1:1/v1/chat/completions",
            String::from("placeholder-not-used"),
            Duration::from_secs(1),
        );
        let error = transport.complete(&request).unwrap_err();
        assert!(
            !matches!(error, ProviderError::SecretInRequest(_)),
            "benign text was refused as a secret: {error}"
        );
    }

    #[test]
    fn missing_key_is_reported_without_a_value() {
        let error = ProviderError::MissingKey;
        assert!(error.to_string().contains("SUBQ_API_KEY"));
    }

    #[test]
    fn the_http_adapter_debug_never_prints_the_key() {
        let transport = SubqHttpTransport::new(
            "https://api.subq.ai/v1/chat/completions",
            String::from("sk-sentinel-value"),
            Duration::from_secs(1),
        );
        let debug = format!("{transport:?}");
        assert!(!debug.contains("sk-sentinel-value"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains("api.subq.ai"), "the endpoint stays visible");
    }
}
