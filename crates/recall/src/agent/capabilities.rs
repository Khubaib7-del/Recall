//! Provider capability discovery for the agent runtime.
//!
//! The engine never assumes one provider's feature set: native tool calling,
//! structured output, streaming, reasoning control, caching and usage
//! reporting are declared capabilities. Adapters read them; the runtime
//! chooses the decision protocol and the context budget from them.

/// What a provider adapter can actually do. Declared honestly - an
/// unsupported feature is `false`, never silently emulated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCapabilities {
    /// Advertised context window in tokens, when the provider publishes one.
    /// Used only for conservative byte budgeting - never as a hardcoded
    /// constant in the runtime.
    pub context_tokens: Option<u64>,
    /// Advertised maximum generated tokens, when known.
    pub max_output_tokens: Option<u64>,
    pub streaming: bool,
    /// Native function/tool calling in the request and response.
    pub native_tool_calling: bool,
    /// A JSON-schema constrained reply (`response_format` and friends).
    pub structured_output: bool,
    /// A reasoning-effort control.
    pub reasoning_control: bool,
    /// Server-side prompt caching.
    pub prompt_caching: bool,
    /// Reports prompt/completion token usage.
    pub reports_usage: bool,
    /// Reports how many prompt tokens were served from cache.
    pub reports_cached_tokens: bool,
}

/// Conservative planning ratio: one token is assumed to be at most this many
/// bytes. It only ever *underestimates* how much text fits, and is never
/// presented as a measured token count.
pub const PLANNING_BYTES_PER_TOKEN: u64 = 3;

impl ProviderCapabilities {
    /// The direct SubQ Savant 1.4 profile, as documented by the provider.
    pub fn subq_savant_1_4() -> Self {
        Self {
            context_tokens: Some(4_000_000),
            max_output_tokens: None,
            streaming: true,
            native_tool_calling: true,
            structured_output: true,
            reasoning_control: true,
            prompt_caching: true,
            reports_usage: true,
            reports_cached_tokens: true,
        }
    }

    /// A long-context provider without native tools: decisions arrive as
    /// schema-constrained JSON.
    pub fn long_context_structured() -> Self {
        Self {
            context_tokens: Some(2_000_000),
            max_output_tokens: Some(32_000),
            streaming: true,
            native_tool_calling: false,
            structured_output: true,
            reasoning_control: false,
            prompt_caching: true,
            reports_usage: true,
            reports_cached_tokens: false,
        }
    }

    /// A compact provider with native tools but a much smaller window, no
    /// structured output, no streaming and partial usage reporting.
    pub fn compact_native() -> Self {
        Self {
            context_tokens: Some(32_000),
            max_output_tokens: Some(4_096),
            streaming: false,
            native_tool_calling: true,
            structured_output: false,
            reasoning_control: false,
            prompt_caching: false,
            reports_usage: true,
            reports_cached_tokens: false,
        }
    }

    /// How the runtime asks this provider for a decision.
    pub fn decision_protocol(&self) -> DecisionProtocol {
        if self.native_tool_calling {
            DecisionProtocol::NativeTools
        } else if self.structured_output {
            DecisionProtocol::StructuredJson
        } else {
            DecisionProtocol::PlainJson
        }
    }

    /// Conservative byte budget for one request derived from the advertised
    /// window, or `None` when the provider does not advertise one. The
    /// runtime's own limit still applies on top.
    pub fn planning_context_bytes(&self) -> Option<u64> {
        self.context_tokens
            .map(|tokens| tokens.saturating_mul(PLANNING_BYTES_PER_TOKEN))
    }

    /// One-line description for the project panel and receipts.
    pub fn summary(&self) -> String {
        let window = self
            .context_tokens
            .map(|tokens| format!("{} tokens", compact_tokens(tokens)))
            .unwrap_or_else(|| String::from("window unknown"));
        format!(
            "{window} · tools: {} · structured: {} · streaming: {} · usage: {}",
            if self.native_tool_calling {
                "native"
            } else {
                "json"
            },
            if self.structured_output { "yes" } else { "no" },
            if self.streaming { "yes" } else { "no" },
            if self.reports_usage {
                if self.reports_cached_tokens {
                    "full"
                } else {
                    "partial"
                }
            } else {
                "none"
            }
        )
    }
}

/// The neutral decision protocol chosen from capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionProtocol {
    /// Provider-native function calls.
    NativeTools,
    /// JSON decision in the reply, constrained by a schema.
    StructuredJson,
    /// JSON decision in the reply, no schema support.
    PlainJson,
}

impl DecisionProtocol {
    pub fn label(self) -> &'static str {
        match self {
            DecisionProtocol::NativeTools => "native tools",
            DecisionProtocol::StructuredJson => "structured json",
            DecisionProtocol::PlainJson => "plain json",
        }
    }
}

/// A named provider configuration: identity plus capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderProfile {
    /// Human label, e.g. `SubQ Savant 1.4`.
    pub name: String,
    /// Host that receives data, e.g. `api.subq.ai`. Shown before approval.
    pub host: String,
    pub capabilities: ProviderCapabilities,
}

impl ProviderProfile {
    pub fn subq_savant_1_4() -> Self {
        Self {
            name: String::from("SubQ Savant 1.4"),
            host: String::from("api.subq.ai"),
            capabilities: ProviderCapabilities::subq_savant_1_4(),
        }
    }

    pub fn new(name: &str, host: &str, capabilities: ProviderCapabilities) -> Self {
        Self {
            name: name.to_string(),
            host: host.to_string(),
            capabilities,
        }
    }
}

fn compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.0}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_protocol_follows_capabilities() {
        assert_eq!(
            ProviderCapabilities::subq_savant_1_4().decision_protocol(),
            DecisionProtocol::NativeTools
        );
        assert_eq!(
            ProviderCapabilities::long_context_structured().decision_protocol(),
            DecisionProtocol::StructuredJson
        );
        assert_eq!(
            ProviderCapabilities::compact_native().decision_protocol(),
            DecisionProtocol::NativeTools
        );
        let mut plain = ProviderCapabilities::compact_native();
        plain.native_tool_calling = false;
        assert_eq!(plain.decision_protocol(), DecisionProtocol::PlainJson);
    }

    #[test]
    fn planning_budget_is_derived_not_hardcoded() {
        assert_eq!(
            ProviderCapabilities::subq_savant_1_4().planning_context_bytes(),
            Some(4_000_000 * PLANNING_BYTES_PER_TOKEN)
        );
        assert_eq!(
            ProviderCapabilities::compact_native().planning_context_bytes(),
            Some(32_000 * PLANNING_BYTES_PER_TOKEN)
        );
        let mut unknown = ProviderCapabilities::compact_native();
        unknown.context_tokens = None;
        assert_eq!(unknown.planning_context_bytes(), None);
    }

    #[test]
    fn capability_summaries_are_honest_per_profile() {
        let subq = ProviderCapabilities::subq_savant_1_4().summary();
        assert!(subq.contains("4.0M tokens"));
        assert!(subq.contains("tools: native"));
        let compact = ProviderCapabilities::compact_native().summary();
        assert!(compact.contains("32K tokens"));
        assert!(compact.contains("streaming: no"));
    }
}
