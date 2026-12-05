//! OpenCode v2 owns its transcript. The private server only sees an empty
//! location and the published context the app supplies. Fix applies a text patch
//! locally after that server has stopped, without giving the model checkout access.

use super::{
    Action, Cancellation, ContentBlock, Effort, Event, Model, OutputSink, Profile, ProviderAdapter,
    ProviderError, RunRequest, RunResult, Session, SessionOutput,
};
use crate::git::process::{CommandRunning, ProcessRunner, ToolLocator};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(125);
const READY: Duration = Duration::from_secs(8);
const TURN_LIMIT: Duration = Duration::from_secs(600);
const DENY: &str = r#"[{"action":"*","resource":"*","effect":"deny"}]"#;

#[derive(Clone)]
pub struct Adapter {
    executable: String,
    location: PathBuf,
}

impl Adapter {
    pub fn new(executable: String) -> Self {
        Self {
            executable,
            location: crate::persistence::LocalStore::default_root().join("opencode-context"),
        }
    }

    fn server(&self, cancel: &Cancellation) -> Result<Server, ProviderError> {
        Server::start(self, cancel)
    }

    fn execute(
        &self,
        request: &RunRequest,
        prompt: &str,
        cancel: &Cancellation,
        session_id: &mut Option<String>,
        fork: &mut bool,
        emit: impl Fn(Event),
    ) -> Result<RunResult, ProviderError> {
        let schema = request.json_schema.as_deref().map(parse_schema).transpose()?;
        let mut server = self.server(cancel)?;
        let model = server.selection(&request.profile, cancel)?;
        let id = server.session(session_id.as_deref(), *fork)?;
        *session_id = Some(id.clone());
        *fork = false;
        emit(Event::Initialized { session_id: id.clone(), model: None });

        let text = format_prompt(request, prompt, schema.as_ref());
        let show_partial = request.action == Action::Discuss && schema.is_none();
        let response = server.turn(&id, &model, &text, cancel, show_partial.then_some(&emit));
        drop(server);
        check_cancel(cancel)?;
        let (message_id, mut result) = response?;

        if request.action == Action::Fix {
            apply_fix(&request.cwd, result.text.as_deref().ok_or(ProviderError::BadOutput)?, cancel)?;
            result.text = Some("Applied the proposed patch to the checkout.".into());
        } else if let Some(schema) = schema {
            let raw = result.text.as_deref().ok_or(ProviderError::BadOutput)?;
            let output: Value = serde_json::from_str(unfence(raw, "json")).map_err(|_| ProviderError::BadOutput)?;
            if !matches_schema(&output, &schema) {
                return Err(ProviderError::BadOutput);
            }
            result.structured_output = Some(output);
        }
        if result.structured_output.is_none() {
            if let Some(text) = &result.text {
                emit(Event::Assistant { message_id, blocks: vec![ContentBlock::Text(text.clone())] });
            }
        }
        Ok(result)
    }
}

impl ProviderAdapter for Adapter {
    fn catalog(&self, _cwd: &Path) -> Result<Vec<Model>, ProviderError> {
        let cancel = Cancellation::default();
        let mut server = self.server(&cancel)?;
        let (models, _) = server.catalog(&cancel, |_, _| true)?;
        Ok(models.into_iter().map(CatalogModel::into_model).collect())
    }

    fn supports(&self, action: Action) -> Result<(), ProviderError> {
        if action == Action::Fix && ToolLocator::find("git").is_none() {
            return Err(ProviderError::Unsupported("OpenCode Fix requires Git to validate and apply the patch.".into()));
        }
        self.server(&Cancellation::default()).map(drop)
    }

    fn session(&self, request: RunRequest, sink: OutputSink) -> Result<Box<dyn Session>, ProviderError> {
        validate_request(&request)?;
        let adapter = self.clone();
        let (send, receive) = mpsc::channel::<(String, Cancellation)>();
        let active = Arc::new(Mutex::new(None));
        let worker_active = Arc::clone(&active);
        let worker = thread::spawn(move || {
            let mut session_id = request.resume_session_id.clone();
            let mut fork = request.fork_session;
            while let Ok((prompt, cancel)) = receive.recv() {
                let result = adapter.execute(&request, &prompt, &cancel, &mut session_id, &mut fork, |event| {
                    sink(SessionOutput::Event(event));
                });
                *worker_active.lock().unwrap() = None;
                let result = result.unwrap_or_else(|error| RunResult {
                    session_id: session_id.clone().filter(|_| !fork),
                    is_error: true,
                    subtype: if error == ProviderError::Cancelled { "cancelled" } else { "error" }.into(),
                    text: Some(error.to_string()),
                    ..RunResult::default()
                });
                sink(SessionOutput::Event(Event::Result(result)));
            }
            sink(SessionOutput::Exited { status: 0, stderr: String::new() });
        });
        Ok(Box::new(Conversation {
            send: Mutex::new(Some(send)),
            active,
            worker: Mutex::new(Some(worker)),
        }))
    }

    fn run(&self, request: RunRequest, prompt: &str, cancel: &Cancellation) -> Result<RunResult, ProviderError> {
        validate_request(&request)?;
        let mut session_id = request.resume_session_id.clone();
        let mut fork = request.fork_session;
        self.execute(&request, prompt, cancel, &mut session_id, &mut fork, |_| {})
    }
}

fn validate_request(request: &RunRequest) -> Result<(), ProviderError> {
    if request.fork_session && request.resume_session_id.is_none() {
        return Err(failed("cannot fork without a session ID"));
    }
    if request.action == Action::Fix && request.json_schema.is_some() {
        return Err(ProviderError::Unsupported("OpenCode Fix expects a text patch, not structured output.".into()));
    }
    Ok(())
}

type TurnSender = mpsc::Sender<(String, Cancellation)>;

struct Conversation {
    send: Mutex<Option<TurnSender>>,
    active: Arc<Mutex<Option<Cancellation>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Session for Conversation {
    fn send(&self, text: &str) -> Result<(), ProviderError> {
        let send = self.send.lock().unwrap();
        let send = send.as_ref().ok_or_else(|| failed("session closed"))?;
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return Err(failed("a turn is already running"));
        }
        let cancel = Cancellation::default();
        send.send((text.into(), cancel.clone())).map_err(|_| failed("session closed"))?;
        *active = Some(cancel);
        Ok(())
    }

    fn interrupt(&self) {
        if let Some(cancel) = &*self.active.lock().unwrap() {
            cancel.cancel();
        }
    }

    fn terminate(&self) {
        self.send.lock().unwrap().take();
        self.interrupt();
        let worker = self.worker.lock().unwrap().take();
        if let Some(worker) = worker {
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct OwnedChild(Child);

impl Drop for OwnedChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
            // The unreaped child owns a new process group. Include its helpers
            // if an unresponsive provider prevented a clean session interrupt.
            unsafe { kill(-(self.0.id() as i32), 9) };
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Server {
    child: OwnedChild,
    agent: ureq::Agent,
    url: String,
    authorization: String,
    location: PathBuf,
}

#[derive(Debug)]
enum ApiError {
    Status(u16),
    Transport,
    Invalid,
}

impl ApiError {
    fn provider(self, operation: &str) -> ProviderError {
        match self {
            Self::Status(401 | 403) => failed("private server authentication failed"),
            Self::Status(status) => failed(format!("{operation} returned HTTP {status}")),
            Self::Transport => failed(format!("lost contact with the private server during {operation}")),
            Self::Invalid => ProviderError::BadOutput,
        }
    }
}

impl Server {
    fn start(adapter: &Adapter, cancel: &Cancellation) -> Result<Self, ProviderError> {
        check_cancel(cancel)?;
        std::fs::create_dir_all(&adapter.location).map_err(|_| failed("could not create the isolated location"))?;
        let location = adapter.location.canonicalize().map_err(|_| failed("could not resolve the isolated location"))?;
        if std::fs::symlink_metadata(&adapter.location).is_ok_and(|m| m.is_symlink())
            || location.read_dir().map_err(|_| failed("could not inspect the isolated location"))?.next().is_some()
        {
            return Err(failed("the isolated location must be an empty directory"));
        }
        let password = uuid::Uuid::new_v4().simple().to_string();
        let mut command = Command::new(&adapter.executable);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command.args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
            .env("PATH", ToolLocator::search_path())
            .env("OPENCODE_SERVER_PASSWORD", &password)
            .env("OPENCODE_CONFIG_PROJECT_DISABLE", "true")
            .env("OPENCODE_DISABLE_PROJECT_CONFIG", "true")
            .env("OPENCODE_DISABLE_CLAUDE_CODE", "true")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
            .env_remove("OPENCODE_WORKTREE_PATH")
            .env_remove("OPENCODE_WORKTREE_BASE")
            .current_dir(&location)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound {
                ProviderError::NotInstalled
            } else {
                failed("could not start the private server")
            })?;
        let mut child = OwnedChild(child);
        let stdout = child.0.stdout.take().unwrap();
        let (send, receive) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut send = Some(send);
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(port) = parse_port(&line) {
                    if let Some(send) = send.take() {
                        let _ = send.send(port);
                    }
                }
            }
        });
        let start = Instant::now();
        let port = loop {
            check_cancel(cancel)?;
            match receive.recv_timeout(TICK) {
                Ok(port) => break port,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(unsupported()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if start.elapsed() >= READY {
                        return Err(unsupported());
                    }
                }
            }
        };
        let server = Self {
            child,
            agent: ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
                .timeout(Duration::from_secs(3)).build(),
            url: format!("http://127.0.0.1:{port}"),
            authorization: basic_auth(&password),
            location,
        };
        let info = server.call("/api/info", None).map_err(|error| match error {
            ApiError::Status(404) | ApiError::Invalid => unsupported(),
            _ => error.provider("server discovery"),
        })?;
        if info["pid"].as_u64() != Some(u64::from(server.child.0.id())) {
            return Err(failed("could not verify the identity of the private server"));
        }
        // Verify that this installation actually requires the per-child credential.
        match server.agent.get(&format!("{}/api/model", server.url)).call() {
            Err(ureq::Error::Status(401, _)) => Ok(server),
            _ => Err(unsupported()),
        }
    }

    fn call(&self, route: &str, body: Option<Value>) -> Result<Value, ApiError> {
        let url = format!("{}{route}", self.url);
        let result = match body {
            Some(body) => self.agent.post(&url).set("Authorization", &self.authorization).send_json(body),
            None => self.agent.get(&url).set("Authorization", &self.authorization).call(),
        };
        let response = result.map_err(|error| match error {
            ureq::Error::Status(status, _) => ApiError::Status(status),
            _ => ApiError::Transport,
        })?;
        if response.status() == 204 {
            return Ok(Value::Null);
        }
        response.into_json().map_err(|_| ApiError::Invalid)
    }

    fn catalog(
        &mut self,
        cancel: &Cancellation,
        ready: impl Fn(&[CatalogModel], Option<&CatalogModel>) -> bool,
    ) -> Result<(Vec<CatalogModel>, Option<CatalogModel>), ProviderError> {
        let start = Instant::now();
        loop {
            check_cancel(cancel)?;
            let models = self.call("/api/model", None).map_err(|e| e.provider("model catalog"))?;
            let default = self.call("/api/model/default", None).map_err(|e| e.provider("default model"))?;
            let mut models: Vec<CatalogModel> = decode_data(models)?;
            let default: Option<CatalogModel> = decode_data(default)?;
            models.retain(CatalogModel::available);
            let default = default.filter(CatalogModel::available);
            // The first snapshot may be empty while the location loads provider plugins.
            if start.elapsed() >= READY || !models.is_empty() && ready(&models, default.as_ref()) {
                return Ok((models, default));
            }
            thread::sleep(TICK);
        }
    }

    fn selection(&mut self, profile: &Profile, cancel: &Cancellation) -> Result<Value, ProviderError> {
        let eligible = |model: &CatalogModel| {
            profile.effort.as_ref().is_none_or(|effort| model.has_variant(effort))
        };
        let (models, default) = self.catalog(cancel, |models, default| match &profile.model {
            Some(id) => models.iter().any(|m| m.key() == *id),
            None => default.is_some(),
        })?;
        let model = match &profile.model {
            Some(id) => models.iter().find(|m| m.key() == *id)
                .ok_or_else(|| failed(format!("model {id} is no longer available")))?,
            None => default.as_ref().ok_or_else(|| failed("no default model is available. Connect a provider in OpenCode"))?,
        };
        if !eligible(model) {
            return Err(failed(format!("variant {} is not available for {}", profile.effort.as_deref().unwrap_or_default(), model.key())));
        }
        let mut reference = json!({"id": model.id, "providerID": model.provider_id});
        if let Some(variant) = &profile.effort {
            reference["variant"] = json!(variant);
        }
        Ok(reference)
    }

    fn session(&self, resume: Option<&str>, fork: bool) -> Result<String, ProviderError> {
        let deny: Value = serde_json::from_str(DENY).expect("constant permission rules");
        let session = match resume {
            Some(id) if valid_session_id(id) => {
                let source = self.call(&format!("/api/session/{id}"), None).map_err(|e| e.provider("resume"))?;
                self.check_session(&source["data"], &deny)?;
                if fork {
                    self.call(&format!("/api/session/{id}/fork"), Some(json!({}))).map_err(|e| e.provider("fork"))?
                } else {
                    source
                }
            }
            Some(_) => return Err(failed("invalid session ID")),
            None => self.call("/api/session", Some(json!({"title":"MyReviewBuddy", "agent":"build", "permissions":deny})))
                .map_err(|e| e.provider("session creation"))?,
        };
        self.check_session(&session["data"], &deny)?;
        let id = session["data"]["id"].as_str().filter(|id| valid_session_id(id)).ok_or(ProviderError::BadOutput)?;
        if let Some(src) = resume {
            if (!fork && id != src)
                || (fork && (id == src || session["data"]["fork"]["sessionID"].as_str() != Some(src)))
            {
                return Err(ProviderError::BadOutput);
            }
        }
        Ok(id.into())
    }

    fn check_session(&self, session: &Value, deny: &Value) -> Result<(), ProviderError> {
        if session["permissions"] != *deny
            || session["agent"].as_str() != Some("build")
            || session["location"]["directory"].as_str().map(Path::new) != Some(self.location.as_path())
        {
            return Err(ProviderError::Unsupported("OpenCode did not confirm the no-tools rules in the isolated location.".into()));
        }
        Ok(())
    }

    fn turn(
        &self, id: &str, model: &Value, text: &str, cancel: &Cancellation,
        emit: Option<&dyn Fn(Event)>,
    ) -> Result<(String, RunResult), ProviderError> {
        check_cancel(cancel)?;
        let route = format!("/api/session/{id}");
        self.call(&format!("{route}/model"), Some(json!({"model":model}))).map_err(|e| e.provider("model selection"))?;
        check_cancel(cancel)?;
        let result = (|| {
            let prompt = self.call(&format!("{route}/prompt"), Some(json!({"text": text, "files": [], "agents": [], "skills": []})))
                .map_err(|e| e.provider("prompt"))?;
            let message = prompt["data"]["id"].as_str().ok_or(ProviderError::BadOutput)?;
            let start = Instant::now();
            let mut shown = PendingText::default();
            loop {
                check_cancel(cancel)?;
                let messages = self.call(&format!("{route}/message?limit=32"), None).map_err(|e| e.provider("reply"))?;
                check_cancel(cancel)?;
                let turn = turn_messages(&messages, message)?;
                if let Some(result) = completed_turn(turn, id)? {
                    // Idle is persisted before the server releases its execution slot.
                    self.wait(id)?;
                    return Ok(result);
                }
                if let Some(emit) = emit {
                    if let Some(event) = shown.next(turn)? {
                        emit(event);
                    }
                }
                if start.elapsed() >= TURN_LIMIT {
                    return Err(failed("the turn timed out"));
                }
                thread::sleep(TICK);
            }
        })();
        if result.is_err() || cancel.is_cancelled() {
            // Abort the remote request before killing and reaping our server. If
            // either HTTP call fails, dropping OwnedChild is the final stop.
            let _ = self.call(&format!("{route}/interrupt"), Some(json!({})));
            let _ = self.wait(id);
        }
        result
    }

    fn wait(&self, id: &str) -> Result<(), ProviderError> {
        let reply = self.call(&format!("/api/experimental/session/{id}/wait"), Some(json!({})))
            .map_err(|e| e.provider("session stop"))?;
        if !reply.is_null() {
            return Err(ProviderError::BadOutput);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    #[serde(rename = "providerID")]
    provider_id: String,
    name: String,
    variants: Option<Vec<Variant>>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct Variant {
    id: String,
}

impl CatalogModel {
    fn available(&self) -> bool {
        self.enabled != Some(false)
    }

    fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.id)
    }

    fn has_variant(&self, id: &str) -> bool {
        self.variants.iter().flatten().any(|v| v.id == id)
    }

    fn into_model(self) -> Model {
        let id = self.key();
        let effort = match self.variants {
            Some(v) if !v.is_empty() => Effort::Levels(v.into_iter().map(|v| v.id).collect()),
            _ => Effort::Fixed, // The empty variants field is optional in v2.
        };
        Model { id, label: self.name, effort }
    }
}

fn turn_messages<'a>(messages: &'a Value, prompt: &str) -> Result<&'a [Value], ProviderError> {
    let messages = messages["data"].as_array().ok_or(ProviderError::BadOutput)?;
    // The list is newest first. Only inspect messages after our own prompt.
    Ok(messages.iter().position(|m| m["id"].as_str() == Some(prompt))
        .map_or(&[], |index| &messages[..index]))
}

fn assistant_text(msg: &Value) -> Result<String, ProviderError> {
    let mut text = String::new();
    for part in msg["content"].as_array().ok_or(ProviderError::BadOutput)? {
        match part["type"].as_str() {
            Some("text") => text.push_str(part["text"].as_str().ok_or(ProviderError::BadOutput)?),
            Some("reasoning") => {}
            _ => return Err(failed("the reply did not respect the no-tools contract")),
        }
    }
    Ok(text)
}

#[derive(Default)]
struct PendingText {
    shown: Option<(String, String)>,
}

impl PendingText {
    fn next(&mut self, turn: &[Value]) -> Result<Option<Event>, ProviderError> {
        let Some(msg) = turn.iter().find(|m| m["type"] == "assistant") else {
            return Ok(None);
        };
        let id = msg["id"].as_str().ok_or(ProviderError::BadOutput)?;
        let text = assistant_text(msg)?;
        let delta = match &self.shown {
            None => text.as_str(),
            Some((shown_id, shown)) if shown_id == id => text.strip_prefix(shown).unwrap_or_default(),
            // A retry can replace a message. The authoritative final reply replaces
            // the text in the UI, which cannot retract individual deltas.
            _ => return Ok(None),
        };
        if delta.is_empty() {
            return Ok(None);
        }
        let event = Event::TextDelta { message_id: Some(id.into()), text: delta.into() };
        self.shown = Some((id.into(), text));
        Ok(Some(event))
    }
}

fn completed_turn(turn: &[Value], session_id: &str) -> Result<Option<(String, RunResult)>, ProviderError> {
    let Some(idle) = turn.iter().find(|m| m["type"] == "idle") else {
        return Ok(None);
    };
    if idle["outcome"] != "succeeded" {
        return Err(match idle["outcome"].as_str() {
            Some("interrupted") => ProviderError::Cancelled,
            _ => failed("the model request failed. Check the selected model and its OpenCode credentials"),
        });
    }
    let msg = turn.iter().find(|m| m["type"] == "assistant").ok_or(ProviderError::BadOutput)?;
    if msg["finish"] != "stop" {
        return Err(failed("the model did not finish its reply"));
    }
    let text = assistant_text(msg)?;
    if text.trim().is_empty() {
        return Err(ProviderError::BadOutput);
    }
    let id = msg["id"].as_str().ok_or(ProviderError::BadOutput)?;
    let effective_model = msg["model"]["providerID"].as_str().zip(msg["model"]["id"].as_str())
        .map(|(provider, model)| format!("{provider}/{model}"));
    Ok(Some((id.into(), RunResult {
        session_id: Some(session_id.into()),
        subtype: "success".into(),
        text: Some(text),
        cost_usd: msg["cost"].as_f64(),
        effective_model,
        effective_effort: msg["model"]["variant"].as_str().map(str::to_string),
        ..RunResult::default()
    })))
}

fn format_prompt(request: &RunRequest, prompt: &str, schema: Option<&Value>) -> String {
    let mut text = format!(
        "You have no tools or accessible checkout. Use only the published context supplied in the conversation.\n\n{}\n\n{prompt}",
        request.system_prompt.as_deref().unwrap_or("")
    );
    if request.action == Action::Fix {
        text.push_str("\n\nReturn only a Git unified text patch against the supplied checkout context. Use full diff --git headers. Edit or delete existing tracked text files, or add regular non-executable text files. Do not commit, rename, or change file modes. Use no tools.");
    } else if let Some(schema) = schema {
        text.push_str(&format!("\n\nReturn only JSON matching this schema. Do not use Markdown.\n{schema}"));
    }
    text
}

fn parse_schema(raw: &str) -> Result<Value, ProviderError> {
    let schema: Value = serde_json::from_str(raw).map_err(|_| failed("invalid output schema"))?;
    fn known_type(value: &Value) -> bool {
        matches!(value.as_str(), Some("object" | "array" | "string" | "integer" | "number" | "boolean" | "null"))
    }
    fn supported(schema: &Value) -> bool {
        schema.as_object().is_some_and(|fields| fields.iter().all(|(key, value)| match key.as_str() {
            "type" => known_type(value) || value.as_array().is_some_and(|types|
                !types.is_empty()
                    && types.iter().enumerate().all(|(i, kind)| known_type(kind) && !types[..i].contains(kind))),
            "properties" => value.as_object().is_some_and(|v| v.values().all(supported)),
            "items" => supported(value),
            "required" => value.as_array().is_some_and(|v| v.iter().all(Value::is_string)),
            "enum" => value.is_array(),
            "additionalProperties" => value.is_boolean(),
            "description" | "title" => value.is_string(),
            _ => false,
        }))
    }
    if !supported(&schema) {
        return Err(ProviderError::Unsupported("OpenCode does not support a keyword in this output schema.".into()));
    }
    Ok(schema)
}

fn matches_schema(value: &Value, schema: &Value) -> bool {
    let accepts = |kind: &Value| match kind.as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        _ => false,
    };
    let type_ok = schema.get("type").is_none_or(|kind| {
        kind.as_array().map_or_else(|| accepts(kind), |types| types.iter().any(accepts))
    });
    type_ok
        && schema["enum"].as_array().is_none_or(|options| options.contains(value))
        && value.as_array().is_none_or(|array| schema.get("items").is_none_or(|item| array.iter().all(|v| matches_schema(v, item))))
        && value.as_object().is_none_or(|object| {
            schema["required"].as_array().is_none_or(|required| required.iter().all(|k| object.contains_key(k.as_str().unwrap())))
                && object.iter().all(|(key, value)| schema["properties"].get(key).map_or_else(
                    || schema["additionalProperties"] != false, |property| matches_schema(value, property)
                ))
        })
}

fn unfence<'a>(raw: &'a str, language: &str) -> &'a str {
    raw.trim_start().strip_prefix("```").and_then(|v| v.strip_prefix(language))
        .and_then(|v| v.strip_prefix('\n')).and_then(|v| v.trim_end().strip_suffix("\n```"))
        .unwrap_or(raw)
}

fn apply_fix(cwd: &Path, text: &str, cancel: &Cancellation) -> Result<(), ProviderError> {
    check_cancel(cancel)?;
    let git = ToolLocator::find("git").ok_or_else(|| failed("Git was not found"))?;
    let run = |args: &[&str], input: Option<&[u8]>| {
        ProcessRunner::new().run(&git, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), Some(cwd), None, input)
            .map_err(|_| failed("could not run Git to apply the patch"))
    };
    let top = run(&["rev-parse", "--show-toplevel"], None)?;
    let root = cwd.canonicalize().map_err(|_| failed("could not resolve the checkout"))?;
    if top.status != 0 || Path::new(top.stdout_string().trim_end()) != root {
        return Err(failed("Fix requires the root of a Git checkout"));
    }
    // Keep an ending newline, which Git needs even if the answer wrapped the patch.
    let patch = format!("{}\n", unfence(text, "diff").trim_end_matches('\n'));
    if !patch.starts_with("diff --git ") || patch.contains('\0')
        || patch.lines().any(|line| {
            ["old mode ", "new mode ", "rename from ", "rename to ", "copy from ", "copy to ",
                "GIT binary patch", "Binary files "].iter().any(|bad| line.starts_with(bad))
                || line.strip_prefix("new file mode ").is_some_and(|mode| mode != "100644")
                || line.strip_prefix("deleted file mode ").is_some_and(|mode| !matches!(mode, "100644" | "100755"))
                || line.strip_prefix("index ").and_then(|index| index.split_once(' '))
                    .is_some_and(|(_, mode)| !matches!(mode, "100644" | "100755"))
        })
    {
        return Err(failed("Fix requires a Git text patch without renames, copies, or mode changes"));
    }
    let stats = run(&["apply", "--numstat", "-z", "-"], Some(patch.as_bytes()))?;
    if stats.status != 0 || stats.stdout.is_empty() {
        return Err(failed("the proposed patch is not a valid Git text patch"));
    }
    let entries = stats.stdout.strip_suffix(&[0]).ok_or(ProviderError::BadOutput)?;
    let mut staged = vec!["--literal-pathspecs", "diff", "--cached", "--quiet", "--no-ext-diff", "--no-textconv", "--"];
    for entry in entries.split(|b| *b == 0) {
        let path = std::str::from_utf8(entry).ok().and_then(|s| s.splitn(3, '\t').nth(2)).ok_or(ProviderError::BadOutput)?;
        check_patch_path(&root, Path::new(path))?;
        staged.push(path);
    }
    if run(&staged, None)?.status != 0 {
        return Err(failed("the proposed patch would touch staged changes"));
    }
    // Validate against both the index and worktree, so an add cannot overwrite
    // an untracked file and an edit or delete cannot discard local changes.
    let check = run(&["apply", "--no-unsafe-paths", "--no-ignore-whitespace", "--whitespace=nowarn", "--index", "--check", "-"], Some(patch.as_bytes()))?;
    if check.status != 0 {
        return Err(failed("the proposed patch does not apply cleanly to the index and checkout"));
    }
    check_cancel(cancel)?;
    let applied = run(&["apply", "--no-unsafe-paths", "--no-ignore-whitespace", "--whitespace=nowarn", "-"], Some(patch.as_bytes()))?;
    if applied.status != 0 {
        return Err(failed("Git could not apply the proposed patch"));
    }
    Ok(())
}

fn check_patch_path(root: &Path, path: &Path) -> Result<(), ProviderError> {
    let mut components = path.components().peekable();
    if components.peek().is_none() {
        return Err(ProviderError::BadOutput);
    }
    let mut full = root.to_path_buf();
    while let Some(part) = components.next() {
        let std::path::Component::Normal(name) = part else {
            return Err(failed("the proposed patch has a path outside the checkout"));
        };
        if name.to_string_lossy().eq_ignore_ascii_case(".git") {
            return Err(failed("the proposed patch targets Git metadata"));
        }
        full.push(name);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if components.peek().is_some() && meta.is_dir() => {}
            Ok(meta) if components.peek().is_none() && meta.is_file() => {
                #[cfg(unix)]
                if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
                    return Err(failed("the proposed patch would touch a hard link"));
                }
                if std::fs::read_to_string(&full).map_or(true, |s| s.contains('\0')) {
                    return Err(failed("the proposed patch must target text files"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(failed("the proposed patch targets a link or conflicts with a file or directory")),
        }
    }
    Ok(())
}

fn parse_port(line: &str) -> Option<u16> {
    line.trim().strip_prefix("server listening on http://127.0.0.1:")?.parse().ok().filter(|p| *p != 0)
}

fn basic_auth(password: &str) -> String {
    const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("Basic ");
    for chunk in format!("opencode:{password}").as_bytes().chunks(3) {
        let get = |i| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (get(0) << 16) | (get(1) << 8) | get(2);
        for i in 0..4 {
            out.push(if i <= chunk.len() { BASE64[((n >> (18 - i * 6)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn decode_data<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ProviderError> {
    let v = v.as_object().and_then(|obj| obj.get("data")).ok_or(ProviderError::BadOutput)?;
    serde_json::from_value(v.clone()).map_err(|_| ProviderError::BadOutput)
}

fn valid_session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn check_cancel(cancel: &Cancellation) -> Result<(), ProviderError> {
    if cancel.is_cancelled() { Err(ProviderError::Cancelled) } else { Ok(()) }
}

fn failed(message: impl std::fmt::Display) -> ProviderError {
    ProviderError::Failed(format!("OpenCode: {message}."))
}

fn unsupported() -> ProviderError {
    ProviderError::Unsupported("OpenCode requires its authenticated private v2 session API for safe execution.".into())
}

#[cfg(test)]
mod tests;
