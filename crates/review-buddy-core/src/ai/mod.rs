//! The UI and stores deal in AI actions, not executable flags or wire messages.

mod events;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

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
        format!("{} · {} · {}", self.provider.label(), self.model.as_deref().unwrap_or("Default model"),
            self.effort.as_deref().unwrap_or("Default effort"))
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
    Exited { status: i32, stderr: String },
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
