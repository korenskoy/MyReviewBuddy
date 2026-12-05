//! Codex app-server over its local stdio JSON-RPC endpoint.

use super::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(25);
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_FRAME: u64 = 8 * 1024 * 1024;
const MAX_EARLY_NOTIFICATIONS: usize = 32;

pub struct Adapter {
    executable: String,
}

impl Adapter {
    pub fn new(executable: String) -> Self {
        Self { executable }
    }
}

impl ProviderAdapter for Adapter {
    fn catalog(&self, cwd: &Path) -> Result<Vec<Model>, ProviderError> {
        let mut rpc = Transport::spawn(&self.executable, cwd, None)?;
        let cancel = Cancellation::default();
        rpc.initialize(&cancel)?;
        let mut models = Vec::new();
        let mut ids = HashSet::new();
        let mut cursors = HashSet::new();
        let mut cursor = None;
        loop {
            let page: ModelPage =
                serde_json::from_value(rpc.call("model/list", json!({"cursor": cursor, "includeHidden": false}), &cancel)?)
                    .map_err(|_| ProviderError::BadOutput)?;
            for entry in page.data.into_iter().filter(|entry| !entry.hidden) {
                if entry.model.is_empty() || entry.display_name.is_empty() {
                    return Err(ProviderError::BadOutput);
                }
                if ids.insert(entry.model.clone()) {
                    let mut levels = Vec::new();
                    for effort in entry.supported_reasoning_efforts {
                        if !effort.reasoning_effort.is_empty() && !levels.contains(&effort.reasoning_effort) {
                            levels.push(effort.reasoning_effort);
                        }
                    }
                    models.push(Model {
                        id: entry.model,
                        label: entry.display_name,
                        effort: if levels.is_empty() { Effort::Fixed } else { Effort::Levels(levels) },
                    });
                }
            }
            match page.next_cursor {
                None => return Ok(models),
                Some(next) if !next.is_empty() && cursors.insert(next.clone()) => cursor = Some(next),
                Some(_) => return Err(ProviderError::BadOutput),
            }
        }
    }

    fn supports(&self, _action: Action) -> Result<(), ProviderError> {
        // Every action verifies its scope against app-server before sending a prompt.
        Ok(())
    }

    fn session(&self, request: RunRequest, sink: OutputSink) -> Result<Box<dyn Session>, ProviderError> {
        Ok(Box::new(CodexSession {
            executable: self.executable.clone(),
            request: Arc::new(request),
            sink: Arc::from(sink),
            resume: Arc::new(Mutex::new(None)),
            active: Mutex::new(None),
        }))
    }

    fn run(&self, request: RunRequest, prompt: &str, cancel: &Cancellation) -> Result<RunResult, ProviderError> {
        run_turn(&self.executable, &request, None, prompt, cancel, |_| {})
    }
}

struct ActiveTurn {
    cancel: Cancellation,
    done: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

struct CodexSession {
    executable: String,
    request: Arc<RunRequest>,
    sink: Arc<dyn Fn(SessionOutput) + Send + Sync>,
    resume: Arc<Mutex<Option<String>>>,
    active: Mutex<Option<ActiveTurn>>,
}

impl Session for CodexSession {
    fn send(&self, text: &str) -> Result<(), ProviderError> {
        let mut active = self.active.lock().unwrap();
        if active.as_ref().is_some_and(|turn| !turn.done.load(Ordering::Acquire)) {
            return Err(failed("Codex already has an active turn."));
        }
        let cancel = Cancellation::default();
        let for_worker = cancel.clone();
        let request = self.request.clone();
        let resume = self.resume.clone();
        let previous = resume.lock().unwrap().clone();
        let executable = self.executable.clone();
        let prompt = text.to_owned();
        let sink = self.sink.clone();
        let done = Arc::new(AtomicBool::new(false));
        let worker_done = done.clone();
        let worker = thread::spawn(move || {
            let result = run_turn(&executable, &request, previous.as_deref(), &prompt, &for_worker, |event| {
                if let Event::Initialized { session_id, .. } = &event {
                    *resume.lock().unwrap() = Some(session_id.clone());
                }
                sink(SessionOutput::Event(event));
            });
            let result = match result {
                Ok(result) => result,
                Err(err) => RunResult {
                    is_error: true,
                    subtype: if matches!(err, ProviderError::Cancelled) { "cancelled" } else { "error" }.into(),
                    text: Some(err.to_string()),
                    ..Default::default()
                },
            };
            worker_done.store(true, Ordering::Release);
            sink(SessionOutput::Event(Event::Result(result)));
        });
        *active = Some(ActiveTurn { cancel, done, worker });
        Ok(())
    }

    fn interrupt(&self) {
        if let Some(turn) = self.active.lock().unwrap().as_ref() {
            turn.cancel.cancel();
        }
    }

    fn terminate(&self) {
        let turn = self.active.lock().unwrap().take();
        if let Some(turn) = turn {
            turn.cancel.cancel();
            if turn.worker.thread().id() != thread::current().id() {
                let _ = turn.worker.join();
            }
        }
    }
}

impl Drop for CodexSession {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPage {
    data: Vec<CatalogEntry>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEntry {
    model: String,
    display_name: String,
    supported_reasoning_efforts: Vec<EffortOption>,
    #[serde(default)]
    hidden: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffortOption {
    reasoning_effort: String,
}

fn failed(message: impl Into<String>) -> ProviderError {
    ProviderError::Failed(message.into())
}

fn unsupported() -> ProviderError {
    ProviderError::Unsupported("Codex did not confirm the confined permission profile for this action.".into())
}

fn string<'a>(object: &'a Value, key: &str) -> Result<&'a str, ProviderError> {
    object[key].as_str().filter(|s| !s.is_empty()).ok_or(ProviderError::BadOutput)
}

fn stop_if_cancelled(cancel: &Cancellation) -> Result<(), ProviderError> {
    if cancel.is_cancelled() {
        Err(ProviderError::Cancelled)
    } else {
        Ok(())
    }
}

struct Transport {
    child: Child,
    writer: Option<mpsc::Sender<Value>>,
    reader: mpsc::Receiver<Result<Value, ProviderError>>,
    next_id: u64,
}

impl Transport {
    fn spawn(executable: &str, cwd: &Path, scope: Option<(&str, Action)>) -> Result<Self, ProviderError> {
        let mut command = Command::new(executable);
        command.args([
            "app-server",
            "-c",
            "allow_login_shell=false",
            "-c",
            "project_doc_max_bytes=0",
            "-c",
            r#"shell_environment_policy={inherit="none",ignore_default_excludes=false,experimental_use_profile=false,include_only=["PATH"],set={PATH="/usr/bin:/bin"}}"#,
            "-c",
            r#"web_search="disabled""#,
            "-c",
            "analytics.enabled=false",
            "-c",
            "skills.include_instructions=false",
            "--disable",
            "apps",
            "--disable",
            "browser_use",
            "--disable",
            "browser_use_external",
            "--disable",
            "in_app_local_automation",
            "--disable",
            "hooks",
            "--disable",
            "plugins",
            "--disable",
            "memories",
            "--disable",
            "goals",
            "--disable",
            "skill_mcp_dependency_install",
            "--disable",
            "shell_snapshot",
            "--disable",
            "request_permissions_tool",
            "--disable",
            "multi_agent",
            "--disable",
            "multi_agent_v2",
        ]);
        let cwd_text = cwd.to_str().ok_or_else(|| failed("Codex requires a UTF-8 checkout path."))?;
        command.args(["-c", &format!(r#"projects.{}.trust_level="untrusted""#, json!(cwd_text))]);
        if let Some((profile, action)) = scope {
            let permission = if action == Action::Fix { "write" } else { "read" };
            command.args([
                "-c",
                &format!(
                    r#"permissions.{profile}={{filesystem={{":root"="deny",":minimal"="read",":slash_tmp"="deny",":tmpdir"="deny",":workspace_roots"={{"."="{permission}",".git"="deny",".codex"="deny",".agents"="deny",".aws"="deny"}}}},network={{enabled=false}}}}"#,
                ),
                "-c",
                &format!(r#"default_permissions="{profile}""#),
            ]);
        }
        // Codex owns its stored login. Do not copy app credentials into the child or tool environment.
        command.env_clear();
        for key in ["HOME", "USERPROFILE", "CODEX_HOME", "TMPDIR", "TMP", "TEMP", "SystemRoot"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command.env("PATH", crate::git::process::ToolLocator::search_path());
        command.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => ProviderError::NotInstalled,
            _ => failed(format!("Could not start Codex ({:?}).", err.kind())),
        })?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (writer, writes) = mpsc::channel::<Value>();
        let (frames, reader) = mpsc::sync_channel(32);
        let write_errors = frames.clone();
        thread::spawn(move || {
            for frame in writes {
                if serde_json::to_writer(&mut stdin, &frame).is_err() || stdin.write_all(b"\n").and_then(|_| stdin.flush()).is_err()
                {
                    let _ = write_errors.send(Err(failed("Could not write to Codex app-server.")));
                    return;
                }
            }
        });
        thread::spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                let next = match (&mut stdout).take(MAX_FRAME).read_until(b'\n', &mut line) {
                    Ok(0) => Err(failed("Codex app-server exited before replying.")),
                    Ok(_) if line.ends_with(b"\n") => serde_json::from_slice(&line).map_err(|_| ProviderError::BadOutput),
                    Ok(_) => Err(ProviderError::BadOutput),
                    Err(_) => Err(failed("Could not read from Codex app-server.")),
                };
                let end = next.is_err();
                if frames.send(next).is_err() || end {
                    break;
                }
            }
        });
        Ok(Self { child, writer: Some(writer), reader, next_id: 1 })
    }

    fn write(&self, value: Value) -> Result<(), ProviderError> {
        self.writer.as_ref().unwrap().send(value).map_err(|_| failed("Codex app-server stopped reading."))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<u64, ProviderError> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(json!({"id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    fn read(&self) -> Result<Option<Frame>, ProviderError> {
        let frame = match self.reader.recv_timeout(TICK) {
            Ok(frame) => frame?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Ok(None);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed("Codex app-server disconnected.")),
        };
        let method = frame.get("method");
        let id = frame.get("id");
        let result = frame.get("result");
        let error = frame.get("error");
        match (method, id, result, error) {
            (Some(Value::String(method)), None, None, None) => {
                Ok(Some(Frame::Notification(method.clone(), frame["params"].clone())))
            }
            (Some(Value::String(_)), Some(id), None, None) if id.is_string() || id.is_i64() || id.is_u64() => {
                // This client never grants approvals, supplies credentials, or executes external tools.
                self.write(json!({"id": id, "error": {"code": -32601, "message": "Client request not supported"}}))?;
                Ok(None)
            }
            (None, Some(id), Some(result), None) => {
                Ok(Some(Frame::Reply(id.as_u64().ok_or(ProviderError::BadOutput)?, Ok(result.clone()))))
            }
            (None, Some(id), None, Some(error)) => Ok(Some(Frame::Reply(
                id.as_u64().ok_or(ProviderError::BadOutput)?,
                Err(error["code"].as_i64().ok_or(ProviderError::BadOutput)?),
            ))),
            _ => Err(ProviderError::BadOutput),
        }
    }

    fn call(&mut self, method: &str, params: Value, cancel: &Cancellation) -> Result<Value, ProviderError> {
        stop_if_cancelled(cancel)?;
        let id = self.request(method, params)?;
        let deadline = Instant::now() + RPC_TIMEOUT;
        loop {
            stop_if_cancelled(cancel)?;
            if Instant::now() >= deadline {
                return Err(failed(format!("Codex did not respond to {method}.")));
            }
            if let Some(Frame::Reply(reply_id, value)) = self.read()? {
                if reply_id != id {
                    return Err(ProviderError::BadOutput);
                }
                return rpc_result(method, value);
            }
        }
    }

    fn initialize(&mut self, cancel: &Cancellation) -> Result<(), ProviderError> {
        let result = self.call(
            "initialize",
            json!({
                "clientInfo": {"name": "review_buddy", "title": "Review Buddy", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true, "requestAttestation": false},
            }),
            cancel,
        )?;
        string(&result, "userAgent")?;
        self.write(json!({"method": "initialized"}))
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        drop(self.writer.take());
        let deadline = Instant::now() + Duration::from_millis(350);
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(TICK),
                Err(_) => break,
            }
        }
        // A hung server must not retain its worktree, including ordinary child commands.
        #[cfg(unix)]
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", self.child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Frame {
    Reply(u64, Result<Value, i64>),
    Notification(String, Value),
}

fn rpc_result(method: &str, result: Result<Value, i64>) -> Result<Value, ProviderError> {
    result.map_err(|code| {
        if code == -32601 {
            ProviderError::Unsupported(format!("The installed Codex app-server does not support {method}."))
        } else {
            // Raw server diagnostics can contain credentials, paths, or prompt content.
            failed(format!("Codex rejected {method} (code {code})."))
        }
    })
}

fn run_turn(
    executable: &str,
    request: &RunRequest,
    previous: Option<&str>,
    prompt: &str,
    cancel: &Cancellation,
    emit: impl Fn(Event),
) -> Result<RunResult, ProviderError> {
    stop_if_cancelled(cancel)?;
    let cwd = request.cwd.canonicalize().map_err(|_| failed("Could not resolve the Codex checkout."))?;
    let cwd_text = cwd.to_str().ok_or_else(|| failed("Codex requires a UTF-8 checkout path."))?;
    let schema =
        request.json_schema.as_deref().map(serde_json::from_str::<Value>).transpose().map_err(|_| ProviderError::BadOutput)?;
    if schema.as_ref().is_some_and(|schema| !schema.is_object()) {
        return Err(ProviderError::BadOutput);
    }

    // A fresh profile name prevents layered user configuration from adding its own roots.
    let profile = format!("review-buddy-{}", crate::models::new_id());
    let mut rpc = Transport::spawn(executable, &cwd, Some((&profile, request.action)))?;
    rpc.initialize(cancel)?;
    let mcp_servers = disabled_mcp(&mut rpc, cwd_text, cancel)?;

    let model = request.profile.model.as_deref().filter(|model| !model.is_empty());
    let effort = request.profile.effort.as_deref().filter(|effort| !effort.is_empty());
    let mut params = json!({
        "cwd": cwd_text, "runtimeWorkspaceRoots": [cwd_text],
        "approvalPolicy": "never", "approvalsReviewer": "user", "permissions": profile,
        "model": model, "developerInstructions": request.system_prompt,
        "config": {"mcp_servers": mcp_servers},
    });
    let existing = previous.or(request.resume_session_id.as_deref());
    let fork = previous.is_none() && existing.is_some() && request.fork_session;
    let method = match (existing, fork) {
        (Some(thread), true) => {
            params["threadId"] = json!(thread);
            params["ephemeral"] = json!(true);
            "thread/fork"
        }
        (Some(thread), false) => {
            params["threadId"] = json!(thread);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        }
        (None, _) => {
            params["ephemeral"] = json!(request.action != Action::Discuss);
            "thread/start"
        }
    };
    let response = rpc.call(method, params, cancel)?;
    verify_scope(&response, &profile, cwd_text, request.action)?;
    let thread_id = string(&response["thread"], "id")?;
    if existing.is_some_and(|existing| (existing == thread_id) == fork) {
        return Err(ProviderError::BadOutput);
    }
    emit(Event::Initialized { session_id: thread_id.into(), model: response["model"].as_str().map(str::to_string) });
    stop_if_cancelled(cancel)?;
    let params = json!({
        "threadId": thread_id, "input": [{"type": "text", "text": prompt, "text_elements": []}],
        "cwd": cwd_text, "runtimeWorkspaceRoots": [cwd_text], "permissions": profile,
        "approvalPolicy": "never", "approvalsReviewer": "user",
        "model": model, "effort": effort, "outputSchema": schema,
    });
    execute_turn(&mut rpc, params, thread_id, schema.is_some(), cancel, emit)
}

fn disabled_mcp(rpc: &mut Transport, cwd: &str, cancel: &Cancellation) -> Result<Value, ProviderError> {
    let config = rpc.call("config/read", json!({"cwd": cwd}), cancel)?;
    let config = config["config"].as_object().ok_or(ProviderError::BadOutput)?;
    // An empty TOML table would merge with existing entries. Disable each server explicitly.
    match config.get("mcp_servers") {
        None | Some(Value::Null) => Ok(json!({})),
        Some(Value::Object(servers)) => {
            Ok(Value::Object(servers.keys().map(|name| (name.clone(), json!({"enabled": false}))).collect()))
        }
        _ => Err(ProviderError::BadOutput),
    }
}

fn verify_scope(result: &Value, profile: &str, cwd: &str, action: Action) -> Result<(), ProviderError> {
    let sandbox = &result["sandbox"];
    let expected = if action == Action::Fix { "workspaceWrite" } else { "readOnly" };
    if result["activePermissionProfile"]["id"] != profile
        || !result["activePermissionProfile"]["extends"].is_null()
        || result["cwd"] != cwd
        || result["runtimeWorkspaceRoots"] != json!([cwd])
        || result["approvalPolicy"] != "never"
        || sandbox["type"] != expected
        || sandbox["networkAccess"] != false
    {
        return Err(unsupported());
    }
    if action == Action::Fix
        && (sandbox["excludeTmpdirEnvVar"] != true
            || sandbox["excludeSlashTmp"] != true
            || sandbox["writableRoots"].as_array().is_none_or(|roots| roots.iter().any(|root| root != cwd)))
    {
        return Err(unsupported());
    }
    Ok(())
}

fn execute_turn(
    rpc: &mut Transport,
    params: Value,
    thread_id: &str,
    structured: bool,
    cancel: &Cancellation,
    emit: impl Fn(Event),
) -> Result<RunResult, ProviderError> {
    let start = rpc.request("turn/start", params)?;
    let start_deadline = Instant::now() + RPC_TIMEOUT;
    let mut turn_id = None::<String>;
    let mut start_confirmed = false;
    let mut pending: Vec<(String, Value)> = Vec::new();
    let mut cancel_deadline = None;
    let mut interrupt_id = None;
    let mut interrupt_acknowledged = false;
    let mut output = TurnOutput::default();
    loop {
        let now = Instant::now();
        if cancel.is_cancelled() {
            let deadline = *cancel_deadline.get_or_insert(now + INTERRUPT_TIMEOUT);
            if now >= deadline {
                return Err(ProviderError::Cancelled);
            }
            if interrupt_id.is_none() {
                if let Some(id) = &turn_id {
                    interrupt_id = Some(rpc.request("turn/interrupt", json!({"threadId": thread_id, "turnId": id}))?);
                }
            }
        }
        if !start_confirmed && now >= start_deadline {
            return Err(failed("Codex did not respond to turn/start."));
        }
        let frame = match rpc.read() {
            Err(_) if cancel.is_cancelled() => return Err(ProviderError::Cancelled),
            result => result?,
        };
        match frame {
            Some(Frame::Reply(id, result)) if id == start && !start_confirmed => {
                let result = rpc_result("turn/start", result)?;
                let turn = &result["turn"];
                let started = string(turn, "id")?;
                if turn["status"] != "inProgress" || turn_id.as_deref().is_some_and(|id| id != started) {
                    return Err(ProviderError::BadOutput);
                }
                turn_id = Some(started.into());
                start_confirmed = true;
                for (method, params) in pending.drain(..) {
                    if let Some(final_turn) = output.event(&method, params, started, &emit)? {
                        return output.finish(final_turn, thread_id, structured, cancel, &emit);
                    }
                }
            }
            Some(Frame::Reply(id, _)) if Some(id) == interrupt_id && !interrupt_acknowledged => {
                // The reply only acknowledges the request. Work stops on turn/completed.
                interrupt_acknowledged = true;
            }
            Some(Frame::Reply(_, _)) => return Err(ProviderError::BadOutput),
            Some(Frame::Notification(method, params)) if params["threadId"] == thread_id => {
                if start_confirmed {
                    if let Some(final_turn) = output.event(&method, params, turn_id.as_deref().unwrap(), &emit)? {
                        return output.finish(final_turn, thread_id, structured, cancel, &emit);
                    }
                } else {
                    if method == "turn/started" {
                        let announced = string(&params["turn"], "id")?;
                        if turn_id.as_deref().is_some_and(|id| id != announced) {
                            return Err(ProviderError::BadOutput);
                        }
                        turn_id = Some(announced.into());
                    }
                    if pending.len() == MAX_EARLY_NOTIFICATIONS {
                        return Err(ProviderError::BadOutput);
                    }
                    pending.push((method, params));
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct TurnOutput {
    items: HashSet<String>,
    final_answer: Option<String>,
    unphased_answer: Option<String>,
    effective_model: Option<String>,
}

impl TurnOutput {
    fn event(&mut self, method: &str, params: Value, turn_id: &str, emit: &impl Fn(Event)) -> Result<Option<Value>, ProviderError> {
        match method {
            "turn/completed" => {
                if string(&params["turn"], "id")? == turn_id {
                    return Ok(Some(params["turn"].clone()));
                }
            }
            "item/agentMessage/delta" | "item/started" | "item/completed" | "model/rerouted" => {
                if string(&params, "turnId")? != turn_id {
                    return Ok(None);
                }
                match method {
                    "item/agentMessage/delta" => emit(Event::TextDelta {
                        message_id: Some(string(&params, "itemId")?.into()),
                        text: params["delta"].as_str().ok_or(ProviderError::BadOutput)?.into(),
                    }),
                    "item/started" => {
                        if let Some(name) = tool_name(&params["item"]) {
                            let id = string(&params["item"], "id")?.to_owned();
                            emit(Event::Assistant {
                                message_id: format!("codex-tool-{id}"),
                                blocks: vec![ContentBlock::ToolUse { id, name: name.into(), input: "{}".into() }],
                            });
                        }
                    }
                    "item/completed" => self.complete_item(&params["item"], emit)?,
                    "model/rerouted" => self.effective_model = Some(string(&params, "toModel")?.into()),
                    _ => unreachable!(),
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn complete_item(&mut self, item: &Value, emit: &impl Fn(Event)) -> Result<(), ProviderError> {
        let id = string(item, "id")?;
        if !self.items.insert(id.into()) {
            return Ok(());
        }
        if string(item, "type")? == "agentMessage" {
            let text = item["text"].as_str().ok_or(ProviderError::BadOutput)?;
            if !text.trim().is_empty() {
                match item["phase"].as_str() {
                    Some("final_answer") => self.final_answer = Some(text.into()),
                    None if item["phase"].is_null() => self.unphased_answer = Some(text.into()),
                    _ => {}
                }
                emit(Event::Assistant { message_id: id.into(), blocks: vec![ContentBlock::Text(text.into())] });
            }
        } else if let Some(name) = tool_name(item) {
            let status = match item["status"].as_str() {
                Some("completed") => "completed",
                Some("failed") => "failed",
                Some("declined") => "declined",
                _ => "finished",
            };
            emit(Event::ToolResults(vec![ToolResult::new(
                id,
                format!("{name} {status}"),
                matches!(status, "failed" | "declined") || item["exitCode"].as_i64().is_some_and(|code| code != 0),
            )]));
        }
        Ok(())
    }

    fn finish(
        mut self,
        turn: Value,
        thread_id: &str,
        structured: bool,
        cancel: &Cancellation,
        emit: &impl Fn(Event),
    ) -> Result<RunResult, ProviderError> {
        stop_if_cancelled(cancel)?;
        match string(&turn, "status")? {
            "completed" => {}
            "interrupted" => return Err(ProviderError::Cancelled),
            "failed" => return Err(turn_error(&turn["error"])),
            _ => return Err(ProviderError::BadOutput),
        }
        if let Some(items) = turn["items"].as_array() {
            // Some servers include the completed assistant item here as well as (or instead of) the notification.
            for item in items {
                self.complete_item(item, emit)?;
            }
        }
        let text = self.final_answer.or(self.unphased_answer).ok_or(ProviderError::BadOutput)?;
        let structured_output = if structured {
            let value: Value = serde_json::from_str(&text).map_err(|_| ProviderError::BadOutput)?;
            if !value.is_object() {
                return Err(ProviderError::BadOutput);
            }
            Some(value)
        } else {
            None
        };
        Ok(RunResult {
            session_id: Some(thread_id.into()),
            subtype: "success".into(),
            text: Some(text),
            structured_output,
            effective_model: self.effective_model,
            ..Default::default()
        })
    }
}

fn tool_name(item: &Value) -> Option<&'static str> {
    match item["type"].as_str()? {
        "commandExecution" => Some("Command"),
        "fileChange" => Some("Edit"),
        _ => None,
    }
}

fn turn_error(error: &Value) -> ProviderError {
    failed(match error["codexErrorInfo"].as_str() {
        Some("unauthorized") => "Codex is not authorized. Sign in with the Codex CLI.",
        Some("modelNotFound") => "The selected model is no longer available in Codex.",
        Some("rateLimitExceeded" | "usageLimitExceeded" | "apiKeySpendLimitExceeded") => "Codex reached a provider limit.",
        Some("contextWindowExceeded") => "This request exceeded the Codex context window.",
        Some("sandboxError") => "Codex could not run within the required sandbox.",
        _ => "Codex reported a turn failure.",
    })
}

#[cfg(all(test, unix))]
mod tests;
