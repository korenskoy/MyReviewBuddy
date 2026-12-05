use super::*;
use crate::claude::prompts::{PRE_REVIEW_SCHEMA, SUMMARY_SCHEMA};
use crate::models::{AISummary, PreReviewResult};
use std::fs;
use std::os::unix::fs::PermissionsExt;

struct Fixture {
    dir: PathBuf,
    adapter: Adapter,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("review-buddy-codex-{}", crate::models::new_id()));
        fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let executable = dir.join("fixture");
        fs::write(&executable, include_bytes!("fixture.py")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join("mode"), mode).unwrap();
        Self { dir, adapter: Adapter::new(executable.to_str().unwrap().into()) }
    }

    fn request(&self, action: Action) -> RunRequest {
        RunRequest {
            action,
            profile: Profile { provider: Provider::Codex, model: Some("selected-model".into()), effort: Some("xhigh".into()) },
            cwd: self.dir.clone(),
            resume_session_id: None,
            fork_session: false,
            system_prompt: Some("synthetic instructions".into()),
            json_schema: match action {
                Action::Summary => Some(SUMMARY_SCHEMA.into()),
                Action::PreReview => Some(PRE_REVIEW_SCHEMA.into()),
                _ => None,
            },
        }
    }

    fn run(&self, action: Action) -> Result<RunResult, ProviderError> {
        self.adapter.run(self.request(action), "synthetic input", &Cancellation::default())
    }

    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.dir.join("requests.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn wait_for(&self, marker: &str) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.dir.join(marker).is_file() {
            assert!(Instant::now() < deadline, "Missing fixture marker {marker}");
            thread::sleep(TICK);
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn paginates_using_wire_model_and_reasoning_ids() {
    let fixture = Fixture::new("normal");
    let models = fixture.adapter.catalog(&fixture.dir).unwrap();
    assert_eq!(
        models,
        [
            Model {
                id: "dynamic-model".into(),
                label: "Dynamic".into(),
                effort: Effort::Levels(vec!["high".into(), "xhigh".into()])
            },
            Model { id: "fixed-model".into(), label: "Fixed".into(), effort: Effort::Fixed },
        ]
    );
    assert_eq!(fixture.requests()[3]["params"]["cursor"], "page-2");
    let cycle = Fixture::new("cursor-cycle");
    assert_eq!(cycle.adapter.catalog(&cycle.dir), Err(ProviderError::BadOutput));
}

#[test]
fn every_action_uses_its_scope_and_the_final_answer() {
    for action in Action::ALL {
        let fixture = Fixture::new("normal");
        let result = fixture.run(action).unwrap();
        assert_eq!(result.effective_model.as_deref(), Some("effective-model"));
        assert_eq!(result.effective_effort, None);
        match action {
            Action::Summary => assert_eq!(result.decode_output::<AISummary>().unwrap().risks[0].path, None),
            Action::PreReview => assert_eq!(result.decode_output::<PreReviewResult>().unwrap().findings[0].suggestion, None),
            _ => {
                assert_eq!(result.text.as_deref(), Some("Final answer."));
                assert!(result.structured_output.is_none());
            }
        }
        let requests = fixture.requests();
        let thread = requests.iter().find(|frame| frame["method"] == "thread/start").unwrap();
        let turn = requests.iter().find(|frame| frame["method"] == "turn/start").unwrap();
        let schema = fixture.request(action).json_schema.map(|schema| serde_json::from_str::<Value>(&schema).unwrap());
        assert_eq!(turn["params"]["outputSchema"], schema.unwrap_or(Value::Null));
        assert_eq!(thread["params"]["ephemeral"], action != Action::Discuss);
        assert_eq!(thread["params"]["developerInstructions"], "synthetic instructions");
        assert!(requests.iter().any(|frame| frame["id"] == "server-auth" && frame["error"]["code"] == -32601));
        assert!(!format!("{requests:?}").contains("synthetic-credential"));
    }
}

#[test]
fn session_streams_and_resumes_a_durable_thread() {
    let fixture = Fixture::new("legacy-phase");
    let (outputs, events) = mpsc::channel();
    let session = fixture
        .adapter
        .session(
            fixture.request(Action::Discuss),
            Box::new(move |output| {
                outputs.send(output).unwrap();
            }),
        )
        .unwrap();
    for _ in 0..2 {
        session.send("synthetic input").unwrap();
        let mut streamed = false;
        let mut tool = false;
        loop {
            match events.recv_timeout(Duration::from_secs(8)).unwrap() {
                SessionOutput::Event(Event::Initialized { session_id, .. }) => assert_eq!(session_id, "new-thread"),
                SessionOutput::Event(Event::TextDelta { message_id, text }) => {
                    assert_eq!(message_id.as_deref(), Some("answer"));
                    assert_eq!(text, "Final");
                    streamed = true;
                }
                SessionOutput::Event(Event::ToolResults(results)) => {
                    assert_eq!(results[0].content, "Command completed");
                    tool = true;
                }
                SessionOutput::Event(Event::Result(result)) => {
                    assert_eq!(result.text.as_deref(), Some("Final answer."));
                    assert!(streamed && tool);
                    break;
                }
                _ => {}
            }
        }
    }
    session.terminate();
    let requests = fixture.requests();
    let resumed = requests.iter().find(|frame| frame["method"] == "thread/resume").unwrap();
    assert_eq!(resumed["params"]["threadId"], "new-thread");
    assert_eq!(resumed["params"]["excludeTurns"], true);
}

#[test]
fn forks_for_a_draft_without_mutating_the_parent() {
    let fixture = Fixture::new("normal");
    let mut request = fixture.request(Action::DraftComment);
    request.resume_session_id = Some("parent-thread".into());
    request.fork_session = true;
    let result = fixture.adapter.run(request, "synthetic input", &Cancellation::default()).unwrap();
    assert_eq!(result.session_id.as_deref(), Some("new-thread"));
    let requests = fixture.requests();
    let fork = requests.iter().find(|frame| frame["method"] == "thread/fork").unwrap();
    assert_eq!(fork["params"]["threadId"], "parent-thread");
    assert_eq!(fork["params"]["ephemeral"], true);
}

#[test]
fn rejects_malformed_and_mismatched_frames_and_an_invalid_final_result() {
    for mode in ["invalid", "unsolicited", "bad-turn-id", "invalid-result"] {
        assert_eq!(Fixture::new(mode).run(Action::Summary), Err(ProviderError::BadOutput), "{mode}");
    }
    for mode in ["early-eof", "eof-during-turn"] {
        assert!(matches!(Fixture::new(mode).run(Action::Discuss), Err(ProviderError::Failed(_))), "{mode}");
    }
    let error = Fixture::new("failed").run(Action::Discuss).unwrap_err().to_string();
    assert!(error.contains("not authorized"));
    assert!(!error.contains("synthetic-credential"));
}

#[test]
fn missing_scope_fails_closed_before_submitting_the_prompt() {
    let fixture = Fixture::new("unsafe-scope");
    assert!(matches!(fixture.run(Action::Fix), Err(ProviderError::Unsupported(_))));
    assert!(fixture.requests().iter().all(|frame| frame["method"] != "turn/start"));
}

#[test]
fn interruption_waits_for_turn_completion_before_reporting_cancelled() {
    let fixture = Fixture::new("interrupt");
    let cancel = Cancellation::default();
    thread::scope(|scope| {
        let worker = scope.spawn(|| fixture.adapter.run(fixture.request(Action::Fix), "synthetic input", &cancel));
        fixture.wait_for("started");
        cancel.cancel();
        assert_eq!(worker.join().unwrap(), Err(ProviderError::Cancelled));
    });
    assert!(fixture.dir.join("interrupt").is_file());
    assert!(fixture.dir.join("settled").is_file());
}

#[test]
fn terminate_stops_a_child_that_acknowledges_interrupt_but_does_not_finish() {
    let fixture = Fixture::new("hung");
    let (outputs, events) = mpsc::channel();
    let session = fixture
        .adapter
        .session(
            fixture.request(Action::Fix),
            Box::new(move |output| {
                outputs.send(output).unwrap();
            }),
        )
        .unwrap();
    session.send("synthetic input").unwrap();
    fixture.wait_for("started");
    let start = Instant::now();
    session.terminate();
    assert!(start.elapsed() < Duration::from_secs(8));
    assert!(fixture.dir.join("interrupt").is_file());
    assert!(!fixture.dir.join("settled").is_file());
    assert!(events.try_iter().any(|event| matches!(event,
        SessionOutput::Event(Event::Result(ref result)) if result.is_error && result.subtype == "cancelled"
    )));
}

#[test]
#[ignore = "non-billable probe against the installed Codex app-server"]
fn installed_app_server_catalog_and_scope() {
    let executable = crate::git::process::ToolLocator::find("codex").expect("Codex CLI");
    let fixture = Fixture::new("unused");
    let models = Adapter::new(executable.clone()).catalog(&fixture.dir).unwrap();
    assert!(!models.is_empty());
    eprintln!(
        "Installed Codex lists {} models; xhigh offered: {}",
        models.len(),
        models.iter().any(|model| matches!(&model.effort, Effort::Levels(levels) if levels.iter().any(|level| level == "xhigh")))
    );
    let cancel = Cancellation::default();
    for action in [Action::Discuss, Action::Fix] {
        let scope = format!("review-buddy-{}", crate::models::new_id());
        let mut rpc = Transport::spawn(&executable, &fixture.dir, Some((&scope, action))).unwrap();
        rpc.initialize(&cancel).unwrap();
        let mcp_servers = disabled_mcp(&mut rpc, fixture.dir.to_str().unwrap(), &cancel).unwrap();
        let result = rpc
            .call(
                "thread/start",
                json!({
                    "cwd": fixture.dir, "runtimeWorkspaceRoots": [fixture.dir],
                    "approvalPolicy": "never", "permissions": scope, "ephemeral": true,
                    "config": {"mcp_servers": mcp_servers},
                }),
                &cancel,
            )
            .unwrap();
        verify_scope(&result, &scope, fixture.dir.to_str().unwrap(), action).unwrap();
    }
}
