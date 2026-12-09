//! The UI and stores deal in AI actions, not executable flags or wire messages.

pub mod antigravity;
pub mod claude;
pub mod codex;
mod events;
pub mod opencode;
mod patch;
mod schema;
pub mod transcript;
pub mod transport;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use crate::language::Language;

pub use events::{ContentBlock, Event, RunResult, ToolResult};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Provider {
    #[default]
    Claude,
    Codex,
    OpenCode,
    Antigravity,
}

impl Provider {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::OpenCode, Self::Antigravity];

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity",
        }
    }

    pub fn executable(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Antigravity => "agy",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Discuss,
    Fix,
    Summary,
    PreReview,
    DraftComment,
}

impl Action {
    pub const ALL: [Self; 5] = [Self::Discuss, Self::Fix, Self::Summary, Self::PreReview, Self::DraftComment];

    pub fn label(self) -> &'static str {
        match self {
            Self::Discuss => "Discuss",
            Self::Fix => "Fix it",
            Self::Summary => "Summary",
            Self::PreReview => "AI pre-review",
            Self::DraftComment => "Draft comment",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Profile {
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Profile {
    pub fn label(&self) -> String {
        format!(
            "{} · {} · {}",
            self.provider.label(),
            self.model.as_deref().unwrap_or("Default model"),
            self.effort.as_deref().unwrap_or("Default effort")
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProfileChoice {
    Saved(String),
    Custom(Profile),
}

impl From<Profile> for ProfileChoice {
    fn from(profile: Profile) -> Self {
        Self::Custom(profile)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedProfile {
    pub id: String,
    pub name: String,
    pub profile: Profile,
}

pub const PROMPT_FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunKey {
    pub base_oid: String,
    pub head_oid: String,
    pub action: Action,
    pub profile: Profile,
    pub prompt_format: u32,
    /// The requested prose language, not a detection of the provider's output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_language: Option<Language>,
}

impl RunKey {
    pub fn new(detail: &crate::PRDetail, action: Action, profile: Profile) -> Self {
        Self {
            base_oid: detail.base_oid.clone(), head_oid: detail.head_oid.clone(), action, profile,
            prompt_format: PROMPT_FORMAT, response_language: None,
        }
    }

    pub fn with_response_language(mut self, language: Option<Language>) -> Self {
        self.response_language = language;
        self
    }

    pub fn matches_revision(&self, detail: &crate::PRDetail) -> bool {
        self.base_oid == detail.base_oid && self.head_oid == detail.head_oid
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStamp {
    pub key: RunKey,
    pub effective_model: Option<String>,
    pub effective_effort: Option<String>,
}

impl RunStamp {
    pub fn requested(key: RunKey) -> Self {
        Self { key, effective_model: None, effective_effort: None }
    }

    pub fn confirm(&mut self, result: &RunResult) {
        if let Some(model) = &result.effective_model {
            self.effective_model = Some(model.clone());
        }
        if let Some(effort) = &result.effective_effort {
            self.effective_effort = Some(effort.clone());
        }
    }

    pub fn label(&self) -> String {
        if self.effective_model.is_none() && self.effective_effort.is_none() {
            return format!("{} (requested)", self.key.profile.label());
        }
        format!(
            "{} (requested) → {} · {} (reported)",
            self.key.profile.label(),
            self.effective_model.as_deref().unwrap_or("Model unconfirmed"),
            self.effective_effort.as_deref().unwrap_or("Effort unconfirmed")
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub effort: Effort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effort {
    Levels(Vec<String>),
    Fixed,
    Unknown,
}

pub struct RunRequest {
    pub action: Action,
    pub profile: Profile,
    pub cwd: PathBuf,
    pub resume_session_id: Option<String>,
    pub fork_session: bool,
    pub system_prompt: Option<String>,
    pub json_schema: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    NotInstalled,
    Unsupported(String),
    Failed(String),
    BadOutput,
    Cancelled,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("The provider CLI was not found."),
            Self::Unsupported(s) | Self::Failed(s) => f.write_str(s),
            Self::BadOutput => f.write_str("The provider returned output that could not be parsed."),
            Self::Cancelled => f.write_str("Cancelled"),
        }
    }
}

impl std::error::Error for ProviderError {}

fn input_is_too_large(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "context window",
        "maximum context length",
        "context_length_exceeded",
        "contextlengthexceeded",
        "prompt is too long",
        "prompt too long",
        "input is too long",
        "input too long",
        "input token limit",
        "request too large",
        "request is too large",
        "payload too large",
        "http 413",
    ].iter().any(|pattern| text.contains(pattern))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub action: Action,
    pub profile: Profile,
    pub stage: &'static str,
    pub error: ProviderError,
}

impl Failure {
    pub fn new(action: Action, profile: Profile, stage: &'static str, error: ProviderError) -> Self {
        Self { action, profile, stage, error }
    }

    pub fn message(&self) -> String {
        let cause = match &self.error {
            ProviderError::Failed(s) if input_is_too_large(s) => "The request exceeds the provider's input limit.".into(),
            _ => self.error.to_string(),
        };
        format!("{} · {} · {cause}", self.profile.provider.label(), self.action.label())
    }

    pub fn diagnostic(&self) -> String {
        // Never copy raw provider errors: they can contain transcript, paths, or credentials.
        fn identifier(value: Option<&str>) -> &str {
            match value {
                None => "provider default",
                Some(s)
                    if (1..=90).contains(&s.len())
                        && !s.starts_with(['/', '.'])
                        && !s.contains("//")
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:/#".contains(&b)) =>
                {
                    s
                }
                _ => "(omitted)",
            }
        }
        let (reason, code) = match &self.error {
            ProviderError::NotInstalled => ("CLI not installed", None),
            ProviderError::Unsupported(_) => ("Action or selection not supported", None),
            ProviderError::BadOutput => ("Invalid provider output", None),
            ProviderError::Cancelled => ("Cancelled", None),
            ProviderError::Failed(s) => {
                let lower = s.to_ascii_lowercase();
                let reason = if lower.contains("sign in") || lower.contains("not logged in") || lower.contains("authentication") {
                    "Authentication required"
                } else if lower.contains("rate limit") {
                    "Rate limit"
                } else if input_is_too_large(&lower) {
                    "Request exceeds the provider's input limit"
                } else if lower.contains("timeout") || lower.contains("timed out") {
                    "Timeout"
                } else {
                    "Provider operation failed"
                };
                let code = lower
                    .split_once("exit code ")
                    .and_then(|(_, tail)| tail.split(|c: char| !c.is_ascii_digit() && c != '-').next()?.parse::<i32>().ok());
                (reason, code)
            }
        };
        let code = code.map(|code| format!("\nExit code: {code}")).unwrap_or_default();
        format!(
            "Provider: {}\nAction: {}\nModel: {}\nEffort: {}\nStage: {}\nCause: {}{}",
            self.profile.provider.label(),
            self.action.label(),
            identifier(self.profile.model.as_deref()),
            identifier(self.profile.effort.as_deref()),
            self.stage,
            reason,
            code
        )
    }
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionOutput {
    Event(Event),
    /// Delivered after the final output event and after the provider has stopped work.
    Exited {
        status: i32,
        stderr: String,
    },
}

pub type OutputSink = Box<dyn Fn(SessionOutput) + Send + Sync>;

pub trait Session: Send {
    fn send(&self, text: &str) -> Result<(), ProviderError>;
    fn interrupt(&self);
    fn terminate(&self);
    fn set_turn_active(&self, _active: bool) {}
}

pub trait ProviderAdapter: Send + Sync {
    fn catalog(&self, cwd: &Path) -> Result<Vec<Model>, ProviderError>;
    /// Fail closed if this installation cannot enforce the rights required by the action.
    fn supports(&self, action: Action) -> Result<(), ProviderError>;
    fn session(&self, request: RunRequest, sink: OutputSink) -> Result<Box<dyn Session>, ProviderError>;
    fn run(&self, request: RunRequest, prompt: &str, cancel: &Cancellation) -> Result<RunResult, ProviderError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::AppSettings;

    #[test]
    fn run_key_language_is_optional_in_legacy_states_and_distinguishes_explicit_runs() {
        let legacy = concat!(
            r#"{"baseOid":"base","headOid":"head","action":"summary","#,
            r#""profile":{"provider":"claude","model":null,"effort":null},"promptFormat":1}"#,
        );
        let automatic: RunKey = serde_json::from_str(legacy).unwrap();
        assert_eq!(automatic.response_language, None);
        assert_eq!(serde_json::to_string(&automatic).unwrap(), legacy);

        let english = automatic.clone().with_response_language(Some(Language::English));
        let russian = automatic.clone().with_response_language(Some(Language::Russian));
        assert_ne!(automatic, english);
        assert_ne!(english, russian);
        let encoded = serde_json::to_value(&russian).unwrap();
        assert_eq!(encoded["responseLanguage"], "russian");
        assert_eq!(serde_json::from_value::<RunKey>(encoded).unwrap(), russian);
    }

    #[test]
    fn legacy_model_migrates_with_default_effort_and_override_precedence() {
        let mut settings: AppSettings = serde_json::from_str(r#"{"claudeModel":" opus ","autoSummarize":true}"#).unwrap();
        assert_eq!(settings.global_ai_profile(), Profile { model: Some("opus".into()), ..Default::default() });
        assert!(settings.auto_summarize);
        let action = Profile { provider: Provider::Codex, model: Some("gpt-test".into()), effort: Some("xhigh".into()) };
        let invocation = Profile { provider: Provider::OpenCode, ..Default::default() };
        settings.ai_actions.insert(Action::Summary, action.clone().into());
        assert_eq!(settings.profile(Action::Summary, Some(&invocation.clone().into())), invocation);
        let round_trip: AppSettings = serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(round_trip.profile(Action::Summary, None), action);
        assert_eq!(round_trip.profile(Action::PreReview, None).model.as_deref(), Some("opus"));
    }

    #[test]
    fn saved_profiles_round_trip_and_resolve_without_changing_captured_runs() {
        let legacy = r#"{"aiProfile":{"provider":"codex","model":"old"},"aiActions":{"fix":{"provider":"claude","model":"legacy"}}}"#;
        let mut settings: AppSettings = serde_json::from_str(legacy).unwrap();
        assert_eq!(settings.global_ai_profile().model.as_deref(), Some("old"));
        assert_eq!(
            settings.profile(Action::Fix, None).model.as_deref(),
            Some("legacy")
        );

        let go = Profile {
            provider: Provider::OpenCode,
            model: Some("opencode-go/kimi".into()),
            effort: Some("high".into()),
        };
        let daily = settings.add_ai_profile("Daily".into(), settings.global_ai_profile());
        let go_id = settings.add_ai_profile("Go".into(), go.clone());
        settings.ai_profile = Some(ProfileChoice::Saved(daily.clone()));
        settings
            .ai_actions
            .insert(Action::Summary, ProfileChoice::Saved(go_id.clone()));
        let serialized = serde_json::to_value(&settings).unwrap();
        let mut settings: AppSettings = serde_json::from_value(serialized).unwrap();
        assert_eq!(settings.ai_profiles.len(), 2);
        assert_eq!(settings.profile(Action::Summary, None), go);
        assert_eq!(
            settings
                .profile(Action::Summary, Some(&ProfileChoice::Saved(daily)))
                .model
                .as_deref(),
            Some("old")
        );

        let invocation = ProfileChoice::Saved(go_id.clone());
        let captured = settings.profile(Action::Summary, Some(&invocation));
        settings.ai_profiles[1].name = "Paid".into();
        settings.ai_profiles[1].profile.effort = Some("max".into());
        assert_eq!(captured.effort.as_deref(), Some("high"));
        assert_eq!(
            settings
                .profile(Action::Summary, Some(&invocation))
                .effort
                .as_deref(),
            Some("max")
        );
        settings.remove_ai_profile(&go_id);
        assert_eq!(settings.ai_profiles.len(), 1);
        assert!(matches!(
            settings.ai_actions[&Action::Summary],
            ProfileChoice::Custom(_)
        ));
        assert_eq!(
            settings
                .profile(Action::Summary, Some(&invocation))
                .effort
                .as_deref(),
            Some("max")
        );
        assert_eq!(
            settings
                .profile(Action::Fix, Some(&invocation))
                .model
                .as_deref(),
            Some("legacy")
        );
    }

    #[test]
    fn diagnostic_does_not_copy_provider_output() {
        let failure = Failure::new(
            Action::Summary,
            Profile::default(),
            "provider",
            ProviderError::Failed("Rate limited. Secret token in /private/repo. Exit code 9.".into()),
        );
        let text = failure.diagnostic();
        assert!(text.contains("Rate limit") && text.contains("Exit code: 9"));
        assert!(!text.contains("Secret") && !text.contains("/private/repo"));
    }
}
