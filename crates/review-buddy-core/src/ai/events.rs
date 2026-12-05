use super::ProviderError;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// A content block of a complete assistant message.
#[derive(Clone, Debug, PartialEq)]
pub enum ContentBlock {
    Text(String),
    Thinking(String),
    /// `input` is the tool input as compact JSON with sorted keys.
    ToolUse {
        id: String,
        name: String,
        input: String,
    },
}

/// A tool result reported back to the model.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,
    pub is_error: bool,
}

impl ToolResult {
    pub fn new(tool_use_id: impl Into<String>, content: impl Into<String>, is_error: bool) -> Self {
        ToolResult { tool_use_id: tool_use_id.into(), content: content.into(), is_error }
    }
}

/// The final `result` line of a turn (or of a one-shot run).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct RunResult {
    pub session_id: Option<String>,
    pub is_error: bool,
    pub subtype: String,
    pub text: Option<String>,
    pub cost_usd: Option<f64>,
    pub effective_model: Option<String>,
    pub effective_effort: Option<String>,
    /// `structured_output` when `--json-schema` was used (`null` maps to `None`).
    pub structured_output: Option<Value>,
}

impl RunResult {
    /// Decodes the structured output, falling back to parsing `text` as JSON
    /// (what the Swift app did for summaries and pre-reviews).
    pub fn decode_output<T: DeserializeOwned>(&self) -> Result<T, ProviderError> {
        if let Some(v) = &self.structured_output {
            return serde_json::from_value(v.clone()).map_err(|_| ProviderError::BadOutput);
        }
        match &self.text {
            Some(t) => serde_json::from_str(t).map_err(|_| ProviderError::BadOutput),
            None => Err(ProviderError::BadOutput),
        }
    }
}

/// A decoded line of `claude --output-format stream-json`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Initialized {
        session_id: String,
        model: Option<String>,
    },
    /// Streaming text chunk (`--include-partial-messages`).
    TextDelta {
        message_id: Option<String>,
        text: String,
    },
    /// A complete assistant message.
    Assistant {
        message_id: String,
        blocks: Vec<ContentBlock>,
    },
    /// Tool results reported back to the model.
    ToolResults(Vec<ToolResult>),
    Result(RunResult),
    /// Anything else, e.g. `rate_limit_event`, `system/thinking_tokens`, `stream_event/message_start`.
    Other(String),
}

impl Event {
    pub fn other(t: impl Into<String>) -> Self {
        Event::Other(t.into())
    }
}
