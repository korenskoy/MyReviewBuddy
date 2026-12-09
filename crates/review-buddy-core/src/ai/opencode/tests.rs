use super::*;
use crate::ai::Provider;
use crate::claude::prompts::{PRE_REVIEW_SCHEMA, SUMMARY_SCHEMA};
use crate::models::{AIFinding, AISummary};
use serde::Deserialize;
use std::fs;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("reviewbuddy-opencode-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(action: Action, cwd: &Path) -> RunRequest {
    RunRequest {
        action,
        profile: Profile { provider: Provider::OpenCode, model: None, effort: None },
        cwd: cwd.into(),
        resume_session_id: None,
        fork_session: false,
        system_prompt: None,
        json_schema: None,
    }
}

const SCHEMA: &str = r#"{"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"]}"#;
const PATCH: &str = "diff --git a/example.txt b/example.txt\n--- a/example.txt\n+++ b/example.txt\n@@ -1 +1 @@\n-before\n+after\n";
const ADD: &str = "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+created\n";
const DELETE: &str = "diff --git a/obsolete.txt b/obsolete.txt\ndeleted file mode 100644\n--- a/obsolete.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-remove me\n";
const SUMMARY: &str = r#"{"summary":"Synthetic summary","readingOrder":[],"risks":[{"path":null,"description":"General risk"}]}"#;
const PRE_REVIEW: &str = r#"{"findings":[{"path":"example.txt","side":"RIGHT","startLine":1,"endLine":1,"severity":"low","title":"Synthetic finding","body":"Synthetic body","suggestion":null}]}"#;

#[test]
fn v2_catalog_and_message_are_not_structured_payloads() {
    let m: CatalogModel = decode_data(json!({"data":{"id":"local/alias","providerID":"gateway",
        "name":"Test","modelID":"upstream","variants":[{"id":"high"},{"id":"custom"}]}})).unwrap();
    assert_eq!(m.key(), "gateway/local/alias");
    assert_eq!(m.into_model().effort, Effort::Levels(vec!["high".into(), "custom".into()]));
    let response = json!({"data":[
        {"type":"idle","outcome":"succeeded","id":"idle"},
        {"type":"assistant","id":"msg","finish":"stop","model":{"providerID":"gateway","id":"local/alias","variant":"custom"},
            "content":[{"type":"reasoning","text":"not part of the output"},{"type":"text","text":"{\"answer\":"},{"type":"text","text":"\"ok\"}"}]},
        {"type":"user","id":"prompt"}
    ]});
    let (_, reply) = completed_turn(turn_messages(&response, "prompt").unwrap(), "ses_test").unwrap().unwrap();
    assert_eq!(reply.effective_effort.as_deref(), Some("custom"));
    assert_eq!(reply.effective_model.as_deref(), Some("gateway/local/alias"));
    assert_eq!(reply.text.unwrap(), r#"{"answer":"ok"}"#);
    assert_eq!(reply.session_id.as_deref(), Some("ses_test"));
    assert!(reply.structured_output.is_none());
    assert!(completed_turn(turn_messages(&response, "other").unwrap(), "ses_test").unwrap().is_none());
    assert!(completed_turn(&[json!({"type":"idle","outcome":"failed"})], "ses_test").is_err());
    let schema = parse_schema(SCHEMA).unwrap();
    assert!(matches_schema(&json!({"answer":"ok"}), &schema));
    assert!(!matches_schema(&json!({"answer":5}), &schema));
    assert!(!matches_schema(&json!({"unrelated":"ok"}), &schema));
    assert_eq!(parse_port("server listening on http://127.0.0.1:12345"), Some(12345));
    assert_eq!(parse_port("server listening on http://0.0.0.0:12345"), None);
    assert_eq!(basic_auth("test"), "Basic b3BlbmNvZGU6dGVzdA==");
}

#[test]
fn catalog_includes_go_models_that_appear_after_plugin_activation() {
    let mut plugin_reads = 0;
    let models = discover_catalog(&Cancellation::default(), |route| {
        Ok(match route {
            "/api/plugin" => {
                plugin_reads += 1;
                if plugin_reads == 1 {
                    json!({"data":[]})
                } else {
                    json!({"data":[{"id":"console"}]})
                }
            }
            "/api/model" => {
                let mut models = vec![json!({"id":"free","providerID":"opencode","name":"Free"})];
                if plugin_reads >= 2 {
                    models.push(json!({"id":"paid","providerID":"opencode-go","name":"Go","variants":[{"id":"high"}]}));
                    models.push(json!({"id":"disabled","providerID":"opencode-go","name":"Disabled","enabled":false}));
                }
                json!({"data":models})
            }
            "/api/model/default" => json!({"data":null}),
            _ => panic!("unexpected route: {route}"),
        })
    }).unwrap();
    assert_eq!(
        models.iter().map(CatalogModel::key).collect::<Vec<_>>(),
        ["opencode/free", "opencode-go/paid"]
    );
    assert_eq!(
        models.into_iter().last().unwrap().into_model().effort,
        Effort::Levels(vec!["high".into()])
    );
}

#[test]
fn catalog_falls_back_when_the_plugin_route_is_missing() {
    let list = |route: &str| match route {
        "/api/plugin" => Err(ApiError::Status(404)),
        "/api/model" => Ok(json!({"data":[{"id":"free","providerID":"opencode","name":"Free"}]})),
        "/api/model/default" => Ok(json!({"data":null})),
        _ => panic!("unexpected route: {route}"),
    };
    let cancel = Cancellation::default();
    assert_eq!(discover_catalog(&cancel, list).unwrap()[0].key(), "opencode/free");
    let error = discover_catalog(&cancel, |route| {
        if route == "/api/model" {
            Err(ApiError::Status(500))
        } else {
            list(route)
        }
    }).err().unwrap();
    assert_eq!(error, failed("model catalog returned HTTP 500"));
}

#[test]
fn only_streams_new_text_from_this_prompt() {
    let mut shown = PendingText::default();
    let snapshot = |message_id: &str, text: &str| json!({"data":[
        {"type":"assistant","id": message_id,"content":[{"type":"reasoning","text":"hidden"},{"type":"text","text":text}]},
        {"type":"user","id":"new"},
        {"type":"assistant","id":"old","content":[{"type":"text","text":"Old answer"}]},
    ]});
    let first = snapshot("answer", "Café");
    let second = snapshot("answer", "Café noir");
    let next = |shown: &mut PendingText, messages| shown.next(turn_messages(messages, "new").unwrap()).unwrap();
    assert_eq!(next(&mut shown, &first), Some(Event::TextDelta { message_id: Some("answer".into()), text: "Café".into() }));
    assert_eq!(next(&mut shown, &first), None);
    assert_eq!(next(&mut shown, &second), Some(Event::TextDelta { message_id: Some("answer".into()), text: " noir".into() }));
    assert_eq!(next(&mut shown, &snapshot("retried", "New answer")), None);
}

#[test]
fn validates_nullable_types() {
    let types = parse_schema(r#"{"type":["string","null"]}"#).unwrap();
    assert!(matches_schema(&Value::Null, &types));
    assert!(matches_schema(&json!("path"), &types));
    assert!(!matches_schema(&json!(42), &types));
    assert!(parse_schema(r#"{"type":["string","not-a-type"]}"#).is_err());
}

fn init_git(dir: &Path) {
    assert!(Command::new(ToolLocator::find("git").unwrap()).args(["init", "-q"])
        .current_dir(dir).status().unwrap().success());
    fs::write(dir.join("example.txt"), "before\n").unwrap();
    fs::write(dir.join("obsolete.txt"), "remove me\n").unwrap();
    assert!(Command::new(ToolLocator::find("git").unwrap()).args(["add", "--", "example.txt", "obsolete.txt"])
        .current_dir(dir).status().unwrap().success());
    assert!(Command::new(ToolLocator::find("git").unwrap())
        .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "core.hooksPath=/dev/null",
            "commit", "--no-gpg-sign", "-qm", "Fixture"])
        .current_dir(dir).status().unwrap().success());
}

#[test]
fn fix_can_add_and_delete_text_without_clobbering_changes() {
    let dir = Scratch::new();
    init_git(&dir.0);
    let cancel = Cancellation::default();
    let apply = |patch: &str| apply_fix(&dir.0, patch, &cancel);
    let new = dir.0.join("new.txt");
    let obsolete = dir.0.join("obsolete.txt");
    fs::write(&new, "untracked\n").unwrap();
    assert!(apply(ADD).is_err());
    assert_eq!(fs::read_to_string(&new).unwrap(), "untracked\n");
    fs::remove_file(&new).unwrap();
    fs::create_dir(&new).unwrap();
    assert!(apply(ADD).is_err());
    fs::remove_dir(&new).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.0.join("dangling"), &new).unwrap();
        assert!(apply(ADD).is_err());
        assert!(apply(&ADD.replace("new.txt", "new.txt/child")).is_err());
        fs::remove_file(&new).unwrap();
    }
    assert!(apply(&ADD.replace("100644", "100755")).is_err());
    assert!(apply(&ADD.replace("new.txt", ".git/new.txt")).is_err());
    fs::write(&obsolete, "uncommitted\nremove me\n").unwrap();
    assert!(apply(DELETE).is_err());
    assert_eq!(fs::read_to_string(&obsolete).unwrap(), "uncommitted\nremove me\n");
    fs::write(&obsolete, "remove me\n").unwrap();
    let git = ToolLocator::find("git").unwrap();
    assert!(Command::new(&git).args(["rm", "-q", "--", "obsolete.txt"]).current_dir(&dir.0).status().unwrap().success());
    fs::write(&obsolete, "remove me\n").unwrap();
    assert!(apply(DELETE).is_err());
    assert!(Command::new(&git).args(["reset", "-q", "HEAD", "--", "obsolete.txt"]).current_dir(&dir.0).status().unwrap().success());
    let patch = format!("{ADD}{DELETE}");
    let bad_second = format!("{ADD}{}", DELETE.replace("remove me", "stale text"));
    assert!(apply(&bad_second).is_err());
    assert!(!new.exists() && obsolete.exists());
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(apply_fix(&dir.0, &patch, &cancelled), Err(ProviderError::Cancelled));
    assert!(!new.exists() && obsolete.exists());
    apply(&patch).unwrap();
    assert_eq!(fs::read_to_string(&new).unwrap(), "created\n");
    assert!(!obsolete.exists());
}

#[test]
fn patch_scope_and_cancellation_leave_checkout_untouched() {
    let dir = Scratch::new();
    init_git(&dir.0);
    let cancel = Cancellation::default();
    assert!(apply_fix(&dir.0, &PATCH.replace("example.txt", "../example.txt"), &cancel).is_err());
    assert!(apply_fix(&dir.0, &PATCH.replace("example.txt", ".git/config"), &cancel).is_err());
    fs::write(dir.0.join("untracked.txt"), "before\n").unwrap();
    assert!(apply_fix(&dir.0, &PATCH.replace("example.txt", "untracked.txt"), &cancel).is_err());
    #[cfg(unix)]
    {
        let outside = Scratch::new();
        fs::write(outside.0.join("outside.txt"), "before\n").unwrap();
        std::os::unix::fs::symlink(outside.0.join("outside.txt"), dir.0.join("link.txt")).unwrap();
        assert!(apply_fix(&dir.0, &PATCH.replace("example.txt", "link.txt"), &cancel).is_err());
        assert_eq!(fs::read_to_string(outside.0.join("outside.txt")).unwrap(), "before\n");
    }
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(apply_fix(&dir.0, PATCH, &cancelled), Err(ProviderError::Cancelled));
    assert_eq!(fs::read_to_string(dir.0.join("example.txt")).unwrap(), "before\n");
    apply_fix(&dir.0, PATCH, &cancel).unwrap();
    assert_eq!(fs::read_to_string(dir.0.join("example.txt")).unwrap(), "after\n");
}

#[cfg(unix)]
#[test]
fn incompatible_child_does_not_run_a_prompt() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Scratch::new();
    let executable = dir.0.join("fake-opencode");
    fs::write(&executable, "#!/bin/sh\n[ \"$1\" = serve ] || touch ../prompt-was-run\nexit 2\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut adapter = Adapter::new(executable.to_string_lossy().into());
    adapter.location = dir.0.join("empty");
    let err = adapter.run(request(Action::Summary, &dir.0), "test only", &Cancellation::default()).unwrap_err();
    assert!(matches!(err, ProviderError::Unsupported(_)));
    assert!(!dir.0.join("prompt-was-run").exists());
    assert!(matches!(adapter.supports(Action::Discuss), Err(ProviderError::Unsupported(_))));
}

#[cfg(unix)]
#[test]
#[ignore = "requires the installed OpenCode session API and permission to bind a loopback socket"]
fn real_child_contract_with_synthetic_model() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::PermissionsExt;

    fn fixture(mut stream: TcpStream, seen: mpsc::Sender<Value>, stopped: mpsc::Sender<()>) {
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST /v1/chat/completions "));
        let mut len = 0;
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" { break; }
            if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = size.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let prompt = body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
        seen.send(body.clone()).unwrap();
        if prompt.contains("synthetic authentication failure") {
            stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"Synthetic unauthorized\"}}").unwrap();
            return;
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap();
        let mut chunk = |delta: Value, reason: Value| {
            let chunk = json!({"id":"fixture","object":"chat.completion.chunk","created":0,"model":"test",
                "choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
            write!(stream, "data: {chunk}\n\n").unwrap();
        };
        if prompt.contains("synthetic slow") {
            chunk(json!({"role":"assistant","content":"Only the partial."}), Value::Null);
            for _ in 0..250 {
                if stream.write_all(b": waiting\n\n").is_err() {
                    stopped.send(()).unwrap();
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            return;
        }
        let patch;
        let answer = if prompt.contains("synthetic streaming question") {
            chunk(json!({"role":"assistant","content":"Café"}), Value::Null);
            thread::sleep(Duration::from_millis(750));
            " noir."
        } else if prompt.contains("synthetic invalid") {
            r#"{"answer":42}"#
        } else if prompt.contains("synthetic fix") {
            patch = format!("{PATCH}{ADD}{DELETE}");
            &patch
        } else if prompt.contains("synthetic summary") {
            SUMMARY
        } else if prompt.contains("synthetic pre-review") {
            PRE_REVIEW
        } else {
            r#"{"answer":"ok"}"#
        };
        chunk(json!({"role":"assistant","content":answer}), Value::Null);
        chunk(json!({}), json!("stop"));
        stream.write_all(b"data: [DONE]\n\n").unwrap();
    }

    let work = Scratch::new();
    init_git(&work.0);
    let home = Scratch::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (observed, responses) = mpsc::channel::<Value>();
    let (stop, aborted) = mpsc::channel();
    let seen = |temperature: Option<f64>| {
        let body = responses.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(body["model"], "test");
        assert!(body.get("tools").is_none_or(|t| t.as_array().is_some_and(Vec::is_empty)));
        assert_eq!(body["temperature"].as_f64(), temperature);
        body
    };
    thread::spawn(move || {
        for stream in listener.incoming().take(10) {
            let observed = observed.clone();
            let stop = stop.clone();
            thread::spawn(move || fixture(stream.unwrap(), observed, stop));
        }
    });
    let config = home.0.join("opencode.json");
    fs::write(&config, json!({
        "model":"synthetic/test",
        "snapshots":false,
        "providers":{"synthetic":{
            "name":"Synthetic","package":"@opencode/ai/providers/openai-compatible",
            "settings":{"apiKey":"test-only", "baseURL":format!("http://{address}/v1")},
            "models":{"test":{"name":"Fixture Model","capabilities":{"tools":true},"variants":[
                {"id":"custom","body":{"temperature":0.25}}, {"id":"other","body":{"temperature":0.75}}
            ]}}
        }}
    }).to_string()).unwrap();
    let executable = ToolLocator::find("opencode").expect("install the OpenCode CLI to run this test");
    let wrapper = home.0.join("opencode-probe");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    fs::write(&wrapper, format!(
        "#!/bin/sh\nexec /usr/bin/env -i PATH=\"$PATH\" HOME={} OPENCODE_CONFIG={} OPENCODE_SERVER_PASSWORD=\"$OPENCODE_SERVER_PASSWORD\" OPENCODE_CONFIG_PROJECT_DISABLE=true OPENCODE_DISABLE_PROJECT_CONFIG=true OPENCODE_DISABLE_CLAUDE_CODE=true OPENCODE_DISABLE_MODELS_FETCH=true OPENCODE_DISABLE_FREE_MODELS=true OPENCODE_DISABLE_AUTOUPDATE=true {} \"$@\"\n",
        quote(home.0.to_str().unwrap()), quote(config.to_str().unwrap()), quote(&executable)
    )).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let mut adapter = Adapter::new(wrapper.to_string_lossy().into());
    adapter.location = home.0.join("empty");
    let catalog = adapter.catalog(&work.0).unwrap();
    assert_eq!(catalog.iter().find(|m| m.id == "synthetic/test").unwrap().effort,
        Effort::Levels(vec!["custom".into(), "other".into()]));

    let cancel = Cancellation::default();
    let capture = |r: &RunRequest, prompt: &str| {
        let events = std::cell::RefCell::new(Vec::new());
        let mut session_id = r.resume_session_id.clone();
        let mut fork = r.fork_session;
        let result = adapter.execute(r, prompt, &cancel, &mut session_id, &mut fork,
            |event| events.borrow_mut().push(event)).unwrap();
        (result, events.into_inner())
    };
    for (action, schema, prompt) in [
        (Action::Summary, Some(SUMMARY_SCHEMA), "synthetic summary"),
        (Action::PreReview, Some(PRE_REVIEW_SCHEMA), "synthetic pre-review"),
        (Action::DraftComment, None, "synthetic comment"),
    ] {
        let mut r = request(action, &work.0);
        if let Some(schema) = schema {
            r.json_schema = Some(schema.into());
            r.profile.effort = Some("custom".into());
        }
        let (response, events) = capture(&r, &format!("{prompt} @example.txt is literal"));
        assert_eq!(response.effective_model.as_deref(), Some("synthetic/test"));
        let response_body = seen(if action == Action::DraftComment { None } else { Some(0.25) });
        if schema.is_some() {
            assert_eq!(response.effective_effort.as_deref(), Some("custom"));
            assert!(matches!(events.as_slice(), [Event::Initialized { .. }]));
        }
        match action {
            Action::Summary => assert_eq!(response.decode_output::<AISummary>().unwrap().risks[0].path, None),
            Action::PreReview => {
                #[derive(Deserialize)]
                struct Findings { findings: Vec<AIFinding> }
                assert_eq!(response.decode_output::<Findings>().unwrap().findings[0].suggestion, None);
            }
            _ => {}
        }
        let messages = response_body["messages"].to_string();
        assert!(!messages.contains("before\\n"));
        assert!(messages.contains("@example.txt is literal"));
    }
    let (sink, events) = mpsc::channel();
    let mut r = request(Action::Discuss, &work.0);
    r.profile.model = Some("synthetic/test".into());
    r.profile.effort = Some("other".into());
    let session = adapter.session(r, Box::new(move |event| sink.send(event).unwrap())).unwrap();
    let next = || loop {
        if let SessionOutput::Event(Event::Result(result)) = events.recv_timeout(READY).unwrap() {
            assert!(!result.is_error, "{result:?}");
            break result.session_id.unwrap();
        }
    };
    session.send("synthetic streaming question").unwrap();
    let mut final_text = Vec::new();
    let mut partial = Vec::new();
    let id = loop {
        match events.recv_timeout(READY).unwrap() {
            SessionOutput::Event(Event::TextDelta { text, .. }) => {
                assert!(final_text.is_empty());
                partial.push(text);
            }
            SessionOutput::Event(Event::Assistant { blocks, .. }) => final_text.push(blocks),
            SessionOutput::Event(Event::Result(result)) => {
                assert!(!result.is_error);
                break result.session_id.unwrap();
            }
            _ => {}
        }
    };
    assert_eq!(partial.first().map(String::as_str), Some("Café"));
    assert!("Café noir.".starts_with(&partial.concat()));
    assert_eq!(final_text, vec![vec![ContentBlock::Text("Café noir.".into())]]);
    seen(Some(0.75));
    session.send("second synthetic question").unwrap();
    assert_eq!(next(), id);
    assert!(seen(Some(0.75))["messages"].to_string().contains("synthetic streaming question"));
    session.terminate();

    let mut fix = request(Action::Fix, &work.0);
    fix.resume_session_id = Some(id.clone());
    fix.fork_session = true;
    let (result, fix_events) = capture(&fix, "synthetic fix");
    let [Event::Initialized { .. }, Event::Assistant { blocks, .. }] = fix_events.as_slice() else {
        panic!("Fix emitted unexpected chat events: {fix_events:?}");
    };
    assert_eq!(blocks, &[ContentBlock::Text("Applied the proposed patch to the checkout.".into())]);
    assert_ne!(result.session_id.as_deref(), Some(id.as_str()));
    assert!(seen(None)["messages"].to_string().contains("second synthetic question"));
    assert_eq!(fs::read_to_string(work.0.join("example.txt")).unwrap(), "after\n");
    assert_eq!(fs::read_to_string(work.0.join("new.txt")).unwrap(), "created\n");
    assert!(!work.0.join("obsolete.txt").exists());
    let mut invalid = request(Action::Summary, &work.0);
    invalid.json_schema = Some(SCHEMA.into());
    assert_eq!(adapter.run(invalid, "synthetic invalid", &cancel), Err(ProviderError::BadOutput));
    seen(None);
    let failed = adapter.run(request(Action::Summary, &work.0), "synthetic authentication failure", &cancel);
    assert!(matches!(failed, Err(ProviderError::Failed(_))));
    seen(None);

    let (sink, events) = mpsc::channel();
    let session = adapter.session(request(Action::Discuss, &work.0), Box::new(move |evt| sink.send(evt).unwrap())).unwrap();
    session.send("synthetic slow").unwrap();
    seen(None);
    loop {
        match events.recv_timeout(Duration::from_secs(3)).unwrap() {
            SessionOutput::Event(Event::TextDelta { text, .. }) => {
                assert_eq!(text, "Only the partial.");
                break;
            }
            SessionOutput::Event(Event::Result(result)) => panic!("No partial text before {result:?}"),
            _ => {}
        }
    }
    let start = Instant::now();
    session.interrupt();
    let result = loop {
        match events.recv_timeout(Duration::from_secs(3)).unwrap() {
            SessionOutput::Event(Event::Result(result)) => break result,
            SessionOutput::Event(Event::Assistant { .. }) => panic!("Cancelled assistant sent a final reply"),
            _ => {}
        }
    };
    assert!(result.is_error);
    assert_eq!(result.subtype, "cancelled");
    aborted.recv_timeout(Duration::from_secs(2)).expect("OpenCode left the model stream running");
    assert!(start.elapsed() < Duration::from_secs(3));
    session.send("synthetic question after cancellation").unwrap();
    loop {
        if let SessionOutput::Event(Event::Result(next)) = events.recv_timeout(READY).unwrap() {
            assert!(!next.is_error, "{next:?}");
            assert_eq!(next.session_id, result.session_id);
            break;
        }
    }
    seen(None);
    session.terminate();
}
