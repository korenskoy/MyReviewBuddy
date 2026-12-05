//! Claude Code transport for the shared provider contract.

use super::*;
use crate::claude::session::{ClaudeConfig, ClaudeSession};
use crate::claude::stream_events::StreamJson;
use crate::git::process::base_command;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

pub struct Adapter {
    executable: String,
    rights_supported: OnceLock<()>,
}

impl Adapter {
    pub fn new(executable: String) -> Self {
        Self { executable, rights_supported: OnceLock::new() }
    }

    pub fn config(&self, request: RunRequest) -> ClaudeConfig {
        let mut cfg = ClaudeConfig::discuss(self.executable.clone(), request.cwd, request.action == Action::Fix);
        cfg.model = request.profile.model;
        cfg.effort = request.profile.effort;
        cfg.resume_session_id = request.resume_session_id;
        cfg.fork_session = request.fork_session;
        cfg.append_system_prompt = request.system_prompt;
        cfg.json_schema = request.json_schema;
        cfg
    }
}

impl ProviderAdapter for Adapter {
    fn catalog(&self, _cwd: &Path) -> Result<Vec<Model>, ProviderError> {
        // Initialize the control channel only. Do not send a user message or run in a PR checkout.
        let mut cfg = ClaudeConfig::discuss(self.executable.clone(), std::env::temp_dir(), false);
        cfg.extra_args.push("--no-session-persistence".into());
        let cmd = base_command(&cfg.executable, &cfg.streaming_args(), Some(&cfg.cwd), None);
        let result = transport::capture(
            cmd,
            br#"{"type":"control_request","request_id":"catalog","request":{"subtype":"initialize"}}
"#
            .to_vec(),
            &Cancellation::default(),
            Some(Duration::from_secs(12)),
        )?;
        if result.status != 0 {
            return Err(process_error(result.status, &result.stderr_string()));
        }
        parse_catalog(&result.stdout)
    }

    fn supports(&self, _action: Action) -> Result<(), ProviderError> {
        if self.rights_supported.get().is_none() {
            let args = ["--help".to_string()];
            let cmd = base_command(&self.executable, &args, Some(&std::env::temp_dir()), None);
            let help = transport::capture(cmd, vec![], &Cancellation::default(), Some(Duration::from_secs(5)))?;
            let required = ["--restricted", "--strict-mcp-config", "--no-chrome", "--disable-slash-commands", "--tools"];
            let help_text = help.stdout_string();
            if help.status != 0 || !required.iter().all(|capability| help_text.contains(capability)) {
                return Err(ProviderError::Unsupported(
                    "Claude Code does not advertise the options required for a restricted session.".into(),
                ));
            }
            let _ = self.rights_supported.set(());
        }
        Ok(())
    }

    fn session(&self, request: RunRequest, sink: OutputSink) -> Result<Box<dyn Session>, ProviderError> {
        self.supports(request.action)?;
        Ok(Box::new(ClaudeSession::new(self.config(request), sink)))
    }

    fn run(&self, request: RunRequest, prompt: &str, cancel: &Cancellation) -> Result<RunResult, ProviderError> {
        self.supports(request.action)?;
        let cfg = self.config(request);
        let mut args = cfg.streaming_args();
        if let Some(schema) = cfg.json_schema {
            args.extend(["--json-schema".into(), schema]);
        }
        let cmd = base_command(&cfg.executable, &args, Some(&cfg.cwd), None);
        let result = transport::capture(cmd, StreamJson::user_message(prompt), cancel, None)?;
        let mut effective_model = None;
        let mut final_result = None;
        for event in result.stdout.split(|&b| b == b'\n').filter_map(StreamJson::decode_line) {
            match event {
                Event::Initialized { model, .. } => effective_model = model,
                Event::Result(result) => final_result = Some(result),
                _ => {}
            }
        }
        if result.status != 0 {
            let stderr = result.stderr_string();
            let reason = final_result.as_ref().filter(|r| r.is_error).and_then(|r| r.text.as_deref());
            return Err(process_error(result.status, reason.unwrap_or(&stderr)));
        }
        let mut result = final_result.ok_or(ProviderError::BadOutput)?;
        if result.is_error {
            let reason = result.text.as_deref().unwrap_or_default();
            return Err(process_error(0, reason));
        }
        result.effective_model = result.effective_model.or(effective_model);
        Ok(result)
    }
}

fn process_error(status: i32, text: &str) -> ProviderError {
    let text = text.to_ascii_lowercase();
    let reason = if text.contains("login") || text.contains("sign in") || text.contains("authentication") || text.contains("unauthorized") {
        "Sign in with the Claude Code CLI and try again."
    } else if text.contains("rate limit") {
        "Claude Code rate limited the request."
    } else if input_is_too_large(&text) {
        "The request exceeds the Claude Code context window."
    } else if text.contains("sandbox") {
        "Claude Code could not enable the required isolation."
    } else if text.contains("model") || text.contains("effort") {
        "Claude Code rejected the model or effort."
    } else if text.contains("unknown option") {
        "This Claude Code installation does not support a required option."
    } else {
        "Claude Code stopped before completing the request."
    };
    ProviderError::Failed(if status == 0 { reason.into() } else { format!("{reason} Exit code {status}.") })
}

fn parse_catalog(data: &[u8]) -> Result<Vec<Model>, ProviderError> {
    let value = data
        .split(|&ch| ch == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|v| v["type"] == "control_response" && v["response"]["request_id"] == "catalog")
        .ok_or(ProviderError::BadOutput)?;
    let response = &value["response"];
    if response["subtype"] != "success" {
        return Err(process_error(0, response["error"].as_str().unwrap_or_default()));
    }
    let mut models = vec![];
    for model in response["response"]["models"].as_array().ok_or(ProviderError::BadOutput)? {
        let id = model["value"].as_str().ok_or(ProviderError::BadOutput)?;
        let label = model["displayName"].as_str().unwrap_or(id).to_string();
        let effort = match (model["supportsEffort"].as_bool(), model["supportedEffortLevels"].as_array()) {
            (Some(false), _) => Effort::Fixed,
            (_, Some(levels)) if !levels.is_empty() => {
                Effort::Levels(levels.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            }
            (_, _) => Effort::Unknown,
        };
        models.push(Model { id: id.into(), label: label.clone(), effort: effort.clone() });
        if let Some(resolved) = model["resolvedModel"].as_str() {
            if resolved != id && !models.iter().any(|m| m.id == resolved) {
                models.push(Model { id: resolved.into(), label: resolved.into(), effort });
            }
        }
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn reports_context_limits_without_copying_provider_output() {
        assert_eq!(
            process_error(1, "API Error: Prompt is too long: /private/repo").to_string(),
            "The request exceeds the Claude Code context window. Exit code 1."
        );
    }

    #[test]
    fn catalog_uses_cli_capabilities_and_keeps_aliases() {
        let models = parse_catalog(br#"{"type":"control_response","response":{"request_id":"catalog","subtype":"success","response":{"models":[{"value":"default","resolvedModel":"claude-new","supportsEffort":true,"supportedEffortLevels":["low","max"]},{"value":"fast","supportsEffort":false}]}}}"#).unwrap();
        assert_eq!(models[0].effort, Effort::Levels(vec!["low".into(), "max".into()]));
        assert_eq!(models[1].id, "claude-new");
        assert_eq!(models[2].effort, Effort::Fixed);
    }

    #[test]
    fn one_shot_launches_with_the_selected_model_effort_and_action_rights() {
        let cwd = std::env::temp_dir().join(format!("rb-claude-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&cwd).unwrap();
        let script = cwd.join("fake-claude");
        std::fs::write(
            &script,
            r#"#!/bin/sh
if test "$1" = "--help"; then
    printf '%s\n' '--restricted --strict-mcp-config --no-chrome --disable-slash-commands --tools'
    exit 0
fi
printf '%s\n' "$@" > argv
/bin/cat > input
printf '%s\n' '{"type":"system","subtype":"init","session_id":"local","model":"reported-model"}'
printf '%s\n' '{"type":"result","subtype":"success","result":"finished","effort":"medium"}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = Adapter::new(script.to_str().unwrap().into());
        for action in Action::ALL {
            let request = RunRequest {
                action,
                profile: Profile { model: Some("opus".into()), effort: Some("high".into()), ..Default::default() },
                cwd: cwd.clone(),
                resume_session_id: None,
                fork_session: false,
                system_prompt: None,
                json_schema: None,
            };
            let result = adapter.run(request, "synthetic input", &Cancellation::default()).unwrap();
            let args = std::fs::read_to_string(cwd.join("argv")).unwrap();
            assert!(args.contains("--restricted\n") && args.contains("--model\nopus\n") && args.contains("--effort\nhigh\n"));
            if action == Action::Fix {
                assert!(args.contains("--tools\nRead,Glob,Grep,Edit,Write\n"));
            } else {
                assert!(args.contains("--tools\nRead,Glob,Grep\n"));
            }
            assert!(!args.contains("Bash") && !args.contains("synthetic input"));
            assert!(std::fs::read_to_string(cwd.join("input")).unwrap().contains("synthetic input"));
            assert_eq!(result.effective_model.as_deref(), Some("reported-model"));
            assert_eq!(result.effective_effort.as_deref(), Some("medium"));
        }
        std::fs::remove_dir_all(cwd).unwrap();
    }
}
