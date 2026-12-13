//! Decision-protocol codec for providers without native tool calling.
//!
//! A structured decision is one JSON object: an action, an optional tool with
//! its arguments (as a JSON-encoded string), and text. The codec converts it
//! into the same normalized [`RawToolCall`] list native providers produce, so
//! the engine validates one representation only. It knows nothing about any
//! provider's wire format - it is a neutral protocol projection.

use crate::agent::decision::{ToolSpec, CLARIFY_TOOL, INSUFFICIENT_TOOL};
use crate::agent::{AgentModelRequest, RawToolCall};
use crate::provider::ProviderError;
use serde::Deserialize;

/// Appended to the system prompt when the provider has no native tools.
pub fn protocol_instructions(tools: &[ToolSpec]) -> String {
    let mut text = String::from(
        "[protocol] Decide one step at a time and reply with one JSON object and nothing \
         else: {\"action\":\"tool\"|\"answer\"|\"clarify\"|\"insufficient\", \
         \"tool\":<tool name or null>, \"arguments\":<tool arguments as a JSON-encoded \
         string or null>, \"text\":<answer, question or summary, or null>}. \
         Use action \"tool\" with exactly one tool per turn, action \"answer\" for a final \
         answer, \"clarify\" when one missing fact changes the answer, and \"insufficient\" \
         when the authorized evidence cannot settle it. Cite evidence ids like [E1] in text.",
    );
    if tools.is_empty() {
        text.push_str(" No project tools are available in this turn.");
    } else {
        text.push_str(" Available tools:");
        for tool in tools {
            text.push_str(&format!("\n- {}: {}", tool.name, tool.description));
        }
    }
    text
}

/// The request with the protocol instructions appended (no tools are removed:
/// the adapter still reports which tools exist, the protocol carries them).
pub fn augment(request: &AgentModelRequest) -> AgentModelRequest {
    let mut augmented = request.clone();
    augmented
        .messages
        .push(crate::agent::context::AgentMessage::System(
            protocol_instructions(&request.tools),
        ));
    augmented
}

/// JSON-schema form of the decision, for providers with structured output.
pub fn schema() -> serde_json::Value {
    serde_json::json!({
        "type": "json_schema",
        "json_schema": {
            "name": "recall_agent_decision",
            "strict": true,
            "schema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["tool", "answer", "clarify", "insufficient"] },
                    "tool": { "type": ["string", "null"] },
                    "arguments": { "type": ["string", "null"] },
                    "text": { "type": ["string", "null"] }
                },
                "required": ["action", "tool", "arguments", "text"],
                "additionalProperties": false
            }
        }
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StructuredDecision {
    action: String,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

/// Parse one structured decision into normalized content and tool calls.
pub fn parse(content: &str) -> Result<(String, Vec<RawToolCall>), ProviderError> {
    let decision: StructuredDecision = serde_json::from_str(content.trim()).map_err(|error| {
        ProviderError::InvalidDecision(format!("decision is not the agreed JSON shape: {error}"))
    })?;
    let invalid = |message: &str| ProviderError::InvalidDecision(message.to_string());
    match decision.action.as_str() {
        "tool" => {
            let tool = decision
                .tool
                .filter(|tool| !tool.trim().is_empty())
                .ok_or_else(|| invalid("action \"tool\" needs a tool name"))?;
            if decision
                .text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            {
                return Err(invalid("a tool turn must not carry final answer text"));
            }
            let arguments = decision.arguments.unwrap_or_else(|| String::from("{}"));
            // The arguments must themselves be valid JSON before they reach
            // the engine's strict per-tool parsing.
            serde_json::from_str::<serde_json::Value>(&arguments)
                .map_err(|error| invalid(&format!("tool arguments are not valid JSON: {error}")))?;
            Ok((
                String::new(),
                vec![RawToolCall {
                    id: unique_call_id(),
                    name: tool,
                    arguments,
                }],
            ))
        }
        "answer" => {
            let text = decision
                .text
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| invalid("action \"answer\" needs text"))?;
            if decision.tool.is_some() {
                return Err(invalid("an answer turn must not name a tool"));
            }
            Ok((text, Vec::new()))
        }
        "clarify" | "insufficient" => {
            let text = decision
                .text
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| invalid("this action needs text"))?;
            let (name, arguments) = if decision.action == "clarify" {
                (
                    CLARIFY_TOOL,
                    serde_json::json!({ "question": text }).to_string(),
                )
            } else {
                (
                    INSUFFICIENT_TOOL,
                    serde_json::json!({ "summary": text }).to_string(),
                )
            };
            Ok((
                text,
                vec![RawToolCall {
                    id: unique_call_id(),
                    name: name.to_string(),
                    arguments,
                }],
            ))
        }
        other => Err(invalid(&format!(
            "unknown action {other:?}; expected tool, answer, clarify or insufficient"
        ))),
    }
}

fn unique_call_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!("structured_{}", COUNTER.fetch_add(1, Ordering::SeqCst))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::AgentMessage;
    use crate::agent::decision::tool_catalog;

    #[test]
    fn tool_decisions_normalize_to_a_raw_call() {
        let (content, calls) = parse(
            r#"{"action":"tool","tool":"search_project_source","arguments":"{\"query\":\"x\",\"regex\":false,\"case_insensitive\":false,\"path\":null,\"globs\":[],\"context_lines\":1}","text":null}"#,
        )
        .unwrap();
        assert!(content.is_empty());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "search_project_source");
        assert!(calls[0].id.starts_with("structured_"));
    }

    #[test]
    fn answer_decisions_carry_text_and_no_calls() {
        let (content, calls) =
            parse(r#"{"action":"answer","tool":null,"arguments":null,"text":"It is in [E1]."}"#)
                .unwrap();
        assert_eq!(content, "It is in [E1].");
        assert!(calls.is_empty());
    }

    #[test]
    fn control_decisions_become_control_calls() {
        let (_, calls) =
            parse(r#"{"action":"clarify","tool":null,"arguments":null,"text":"Which cohort?"}"#)
                .unwrap();
        assert_eq!(calls[0].name, CLARIFY_TOOL);
        assert_eq!(calls[0].arguments, r#"{"question":"Which cohort?"}"#);
        let (_, calls) = parse(
            r#"{"action":"insufficient","tool":null,"arguments":null,"text":"No tests found."}"#,
        )
        .unwrap();
        assert_eq!(calls[0].name, INSUFFICIENT_TOOL);
    }

    #[test]
    fn malformed_decisions_are_rejected() {
        for bad in [
            "not json",
            r#"{"action":"dance","tool":null,"arguments":null,"text":null}"#,
            r#"{"action":"tool","tool":null,"arguments":null,"text":null}"#,
            r#"{"action":"tool","tool":"read_project_file","arguments":"not json","text":null}"#,
            r#"{"action":"answer","tool":null,"arguments":null,"text":null}"#,
            r#"{"action":"answer","tool":"x","arguments":null,"text":"hi"}"#,
            r#"{"action":"answer","tool":null,"arguments":null,"text":"hi","extra":1}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_schema_is_strict() {
        let schema = schema();
        let inner = &schema["json_schema"]["schema"];
        assert_eq!(inner["additionalProperties"], false);
        let properties = inner["properties"].as_object().unwrap();
        let required = inner["required"].as_array().unwrap();
        assert_eq!(properties.len(), required.len());
    }

    #[test]
    fn augmentation_appends_protocol_instructions_without_dropping_history() {
        let request = AgentModelRequest {
            messages: vec![AgentMessage::User(String::from("question"))],
            tools: tool_catalog(),
            cache_key: None,
        };
        let augmented = augment(&request);
        assert_eq!(augmented.messages.len(), 2);
        assert_eq!(
            augmented.messages[0],
            AgentMessage::User(String::from("question"))
        );
        match &augmented.messages[1] {
            AgentMessage::System(text) => {
                assert!(text.contains("[protocol]"));
                assert!(text.contains("read_project_file"));
            }
            other => panic!("expected a protocol system message, got {other:?}"),
        }
    }
}
