use super::*;
use std::os::unix::fs::PermissionsExt;

const FIRST: &str = "11b091b2-7c5e-46e8-9899-1c96a0d4c03a";
const FORK: &str = "2811af64-aec3-487b-b7a1-9ae438fb7d75";
const PATCH: &str =
    "diff --git a/example.txt b/example.txt\n--- a/example.txt\n+++ b/example.txt\n@@ -1,4 +1,4 @@\n-old\n+new\n context 1\n context 2\n context 3\n";
const ORIGINAL: &str = "old\ncontext 1\ncontext 2\ncontext 3\ntail\n";

struct Fixture {
    room: Room,
    adapter: Adapter,
    checkout: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let room = Room::new().unwrap();
        let executable = room.0.join("agy");
        fs::write(&executable, FIXTURE).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let checkout = room.0.join("checkout");
        fs::create_dir(&checkout).unwrap();
        fs::write(checkout.join("example.txt"), "old\n").unwrap();
        let mut adapter = Adapter::new(executable.to_string_lossy().into());
        adapter.fixture_root = Some(room.0.clone());
        Self {
            room,
            adapter,
            checkout,
        }
    }

    fn request(&self, action: Action) -> RunRequest {
        RunRequest {
            action,
            profile: Profile {
                provider: Provider::Antigravity,
                model: None,
                effort: None,
            },
            cwd: self.checkout.clone(),
            resume_session_id: None,
            fork_session: false,
            system_prompt: Some("review buddy context".into()),
            json_schema: None,
        }
    }

    fn run(&self, action: Action, prompt: &str) -> Result<RunResult, ProviderError> {
        self.adapter.run(self.request(action), prompt, &Cancellation::default())
    }

    fn init_checkout(&self) {
        let git = |args: &[&str]| {
            assert!(Command::new("/usr/bin/git")
                .args(args).current_dir(&self.checkout).status().unwrap().success());
        };
        git(&["init", "-q"]);
        fs::write(self.checkout.join("example.txt"), ORIGINAL).unwrap();
        git(&["add", "--", "example.txt"]);
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Fixture", "--no-gpg-sign"]);
    }

    fn calls(&self, name: &str) -> Vec<Value> {
        fs::read_to_string(self.room.0.join(name))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn result(rx: &mpsc::Receiver<SessionOutput>) -> RunResult {
        loop {
            let item = rx.recv_timeout(Duration::from_secs(8)).unwrap();
            if let SessionOutput::Event(Event::Result(result)) = item {
                return result;
            }
        }
    }
}

const FIXTURE: &str = r###"#!/usr/bin/env python3
import json, os, signal, subprocess, sys, time
args = sys.argv[1:]
home = os.path.dirname(os.path.abspath(sys.argv[0]))
def get(flag, fallback=None):
    return args[args.index(flag) + 1] if flag in args else fallback
def log(name, obj):
    with open(os.path.join(home, name), "a") as f:
        f.write(json.dumps(obj) + "\n")
def emit(obj):
    print(json.dumps(obj), flush=True)
if args == ["models"]:
    log("catalog", args)
    if os.path.exists(os.path.join(home, "auth-fail")):
        print("Error: authentication required. Run agy to log in.", file=sys.stderr)
        sys.exit(1)
    print("sample-high\tSample (High)\nsample-low\tSample (Low)\nfixed\tFixed Model")
    sys.exit(0)
if get("-p") == "/effort":
    log("catalog", args)
    data = {"adjustable": False}
    if get("--model") != "fixed":
        data = {"adjustable": True, "available": ["low", "high"]}
    emit({"status": "SUCCESS", "command": {"name": "effort", "data": data}})
    sys.exit(0)
first = "11b091b2-7c5e-46e8-9899-1c96a0d4c03a"
fork = "2811af64-aec3-487b-b7a1-9ae438fb7d75"
resumed = get("--conversation")
session = resumed or (fork if os.path.exists(os.path.join(home, "next-fork")) else first)
assert get("--input-format") == get("--output-format") == "stream-json"
assert get("--settings") and json.loads(get("--settings"))["permissions"]["deny"]
assert not os.path.exists("example.txt")
emit({"event": "init", "conversation_id": session, "init": {
    "cwd": os.getcwd(), "permission_mode": "strict", "model": get("--model"),
}})
line = sys.stdin.readline()
assert line
msg = json.loads(line)
assert msg["event"] == "user"
prompt = msg["message"]["content"]
log("turns", {"args": args, "prompt": prompt})
def step(kind, delta):
    emit({"event": "step_update", "step_update": {"step_type": kind, "text_delta": delta}})
def result(**extra):
    emit({"event": "result", "result": {"conversation_id": session, **extra}})
step("agent_response", "intermediate, not the final answer")
if "cancel-me" in prompt:
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    marker = os.path.join(home, "descendant-survived")
    child = subprocess.Popen([sys.executable, "-c", "import time,sys; time.sleep(2); open(sys.argv[1], 'w').close()", marker])
    log("pids", [os.getpid(), child.pid])
    time.sleep(15)
    sys.exit(1)
if "region-failure" in prompt:
    result(status="ERROR", error="FAILED_PRECONDITION (code 400): User location is not supported for the API use.")
    sys.exit(1)
if "tool-attempt" in prompt:
    step("tool", "should not continue")
    time.sleep(15)
if "missing-result" in prompt:
    sys.exit(0)
if "malformed-result" in prompt:
    print("NOT JSON", flush=True)
    sys.exit(0)
if "empty-response" in prompt:
    result(status="SUCCESS", response="  ")
    sys.exit(0)
schema = get("--json-schema")
if schema is not None:
    props = json.loads(schema)["properties"]
    if "patch" in props:
        patch = "diff --git a/example.txt b/example.txt\n--- a/example.txt\n+++ b/example.txt\n@@ -1,4 +1,4 @@\n-old\n+new\n context 1\n context 2\n context 3\n"
        if "unsafe-patch" in prompt:
            patch = patch.replace("example.txt", ".git/config")
        if "wait-for-edit" in prompt:
            for attempt in range(500):
                if os.path.exists(os.path.join(home, "finish-fix")):
                    break
                time.sleep(0.01)
            else:
                sys.exit(1)
            patch += "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+added\n"
        payload = {"patch": patch, "summary": "Updated example."}
    elif "summary" in props:
        payload = {"summary": "Summary.", "readingOrder": [], "risks": [{"path": None, "description": "Risk."}]}
    else:
        payload = {"findings": [{"path":"example.txt","side":"RIGHT","startLine":1,"endLine":1,"severity":"low","title":"Title","body":"Body","suggestion":None}]}
    if "invalid-schema" in prompt:
        payload["extra"] = "not in schema"
    result(status="SUCCESS", response=json.dumps(payload), structured_output=payload)
else:
    result(status="SUCCESS", response="terminal answer")
"###;

#[test]
fn caches_model_specific_effort_and_uses_matching_variant() {
    let f = Fixture::new();
    let catalog = f.adapter.catalog(&f.checkout).unwrap();
    assert_eq!(catalog[0].effort, Effort::Levels(vec!["low".into(), "high".into()]));
    assert_eq!(catalog[2].effort, Effort::Fixed);
    assert_eq!(f.adapter.catalog(&f.checkout).unwrap(), catalog);
    assert_eq!(f.calls("catalog").len(), 3);
    let mut request = f.request(Action::DraftComment);
    request.profile.model = Some("sample-high".into());
    request.profile.effort = Some("low".into());
    let result = f.adapter.run(request, "draft", &Cancellation::default()).unwrap();
    assert_eq!(result.effective_model.as_deref(), Some("sample-low"));
    assert_eq!(result.effective_effort.as_deref(), Some("low"));
    let calls = f.calls("turns");
    let args = calls[0]["args"].as_array().unwrap();
    assert!(args.windows(2).any(|p| p == ["--model", "sample-low"]));
    assert!(args.windows(2).any(|p| p == ["--effort", "low"]));
    assert_eq!(f.calls("catalog").len(), 3);
    let mut invalid = f.request(Action::DraftComment);
    invalid.profile.model = Some("fixed".into());
    invalid.profile.effort = Some("low".into());
    assert!(f.adapter.run(invalid, "draft", &Cancellation::default()).is_err());
    assert_eq!(f.calls("turns").len(), 1);
}

#[test]
fn late_output_is_not_used_and_failures_are_distinct() {
    let f = Fixture::new();
    let result = f.run(Action::DraftComment, "draft").unwrap();
    assert_eq!(result.text.as_deref(), Some("terminal answer"));
    assert_eq!(result.effective_model, None);
    assert_eq!(result.effective_effort, None);
    for prompt in ["missing-result", "malformed-result", "empty-response"] {
        assert_eq!(f.run(Action::DraftComment, prompt), Err(ProviderError::BadOutput));
    }
    assert!(f
        .run(Action::DraftComment, "tool-attempt")
        .unwrap_err()
        .to_string()
        .contains("tool was attempted"));
    assert!(f
        .run(Action::DraftComment, "region-failure")
        .unwrap_err()
        .to_string()
        .contains("location"));
    fs::write(f.room.0.join("auth-fail"), "").unwrap();
    assert!(f
        .adapter
        .catalog(&f.checkout)
        .unwrap_err()
        .to_string()
        .contains("sign-in failed"));
}

#[test]
fn preserves_the_conversation_after_restart_and_forks_without_mutating_it() {
    let f = Fixture::new();
    let (tx, rx) = mpsc::channel();
    let session = f
        .adapter
        .session(
            f.request(Action::Discuss),
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        )
        .unwrap();
    session.send("original discussion").unwrap();
    assert_eq!(Fixture::result(&rx).session_id.as_deref(), Some(FIRST));
    drop(session);

    let mut request = f.request(Action::Discuss);
    request.resume_session_id = Some(FIRST.into());
    let result = f
        .adapter
        .run(request, "native resume", &Cancellation::default())
        .unwrap();
    assert_eq!(result.session_id.as_deref(), Some(FIRST));
    let calls = f.calls("turns");
    assert!(calls[1]["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .any(|p| p == ["--conversation", FIRST]));

    let transcript = f.adapter.transcript_root().join(FIRST);
    let before = fs::read(&transcript).unwrap();
    fs::write(f.room.0.join("next-fork"), "").unwrap();
    let mut request = f.request(Action::DraftComment);
    request.resume_session_id = Some(FIRST.into());
    request.fork_session = true;
    let result = f.adapter.run(request, "draft here", &Cancellation::default()).unwrap();
    assert_eq!(result.session_id.as_deref(), Some(FORK));
    let calls = f.calls("turns");
    assert!(!calls[2]["args"]
        .as_array()
        .unwrap()
        .iter()
        .any(|arg| arg == "--conversation"));
    assert!(calls[2]["prompt"].as_str().unwrap().contains("original discussion"));
    assert!(calls[2]["prompt"].as_str().unwrap().contains("native resume"));
    assert_eq!(fs::read(transcript).unwrap(), before);
}

#[test]
fn validates_the_application_schemas_including_nullable_fields() {
    use crate::claude::prompts::{PRE_REVIEW_SCHEMA, SUMMARY_SCHEMA};
    let f = Fixture::new();
    for (action, schema) in [
        (Action::Summary, SUMMARY_SCHEMA),
        (Action::PreReview, PRE_REVIEW_SCHEMA),
    ] {
        let mut request = f.request(action);
        request.json_schema = Some(schema.into());
        let result = f
            .adapter
            .run(request, "valid-schema", &Cancellation::default())
            .unwrap();
        if action == Action::Summary {
            let decoded = result.decode_output::<crate::AISummary>().unwrap();
            assert_eq!(decoded.risks[0].path, None);
        } else {
            let decoded = result.decode_output::<crate::PreReviewResult>().unwrap();
            assert_eq!(decoded.findings[0].suggestion, None);
        }
        let mut request = f.request(action);
        request.json_schema = Some(schema.into());
        assert_eq!(
            f.adapter.run(request, "invalid-schema", &Cancellation::default()),
            Err(ProviderError::BadOutput)
        );
    }
}

#[test]
fn applies_only_valid_local_text_patches_for_fix() {
    let f = Fixture::new();
    f.init_checkout();
    assert!(f.run(Action::Fix, "unsafe-patch").is_err());
    assert_eq!(fs::read_to_string(f.checkout.join("example.txt")).unwrap(), ORIGINAL);
    let result = f.run(Action::Fix, "valid fix").unwrap();
    assert_eq!(result.text.as_deref(), Some("Updated example."));
    assert_eq!(result.session_id, None);
    assert_eq!(fs::read_to_string(f.checkout.join("example.txt")).unwrap(), ORIGINAL.replacen("old", "new", 1));
    assert!(f.run(Action::Fix, "stale fix").is_err());

    let outside = f.room.0.join("outside.txt");
    fs::write(&outside, "old\n").unwrap();
    fs::remove_file(f.checkout.join("example.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, f.checkout.join("example.txt")).unwrap();
    assert!(apply_patch(&f.checkout, PATCH, &Cancellation::default()).is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "old\n");
}

#[test]
fn fix_does_not_apply_any_hunk_if_user_edits_during_request() {
    let f = Fixture::new();
    f.init_checkout();
    thread::scope(|scope| {
        let response = scope.spawn(|| f.run(Action::Fix, "wait-for-edit"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::metadata(f.room.0.join("turns")).map_or(true, |m| m.len() == 0) {
            assert!(Instant::now() < deadline, "fixture did not receive the prompt");
            thread::sleep(Duration::from_millis(10));
        }
        let file = f.checkout.join("example.txt");
        let changed = ORIGINAL.replace("tail", "user edited the tail");
        fs::write(&file, &changed).unwrap();
        fs::write(f.room.0.join("finish-fix"), "").unwrap();
        assert!(matches!(response.join().unwrap(), Err(ProviderError::Failed(_))));
        assert_eq!(fs::read_to_string(file).unwrap(), changed);
        assert!(!f.checkout.join("new.txt").exists());
    });
}

#[test]
fn interrupt_reaps_the_cli_and_stops_its_descendants_before_completing() {
    let f = Fixture::new();
    let (tx, rx) = mpsc::channel();
    let session = f
        .adapter
        .session(
            f.request(Action::Discuss),
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        )
        .unwrap();
    session.send("cancel-me").unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut pids = f.calls("pids");
    while pids.is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
        pids = f.calls("pids");
    }
    assert!(!pids.is_empty());
    assert!(session.send("second turn").is_err());
    session.interrupt();
    let result = Fixture::result(&rx);
    assert_eq!(result.subtype, "cancelled");
    assert!(result.is_error);
    let main = pids[0][0].as_i64().unwrap().to_string();
    assert!(!Command::new("/bin/kill")
        .args(["-0", &main])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success());
    thread::sleep(Duration::from_secs(2));
    assert!(!f.room.0.join("descendant-survived").exists());
    session.send("new turn after cancellation").unwrap();
    assert_eq!(Fixture::result(&rx).text.as_deref(), Some("terminal answer"));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a host that permits launching a macOS sandbox"]
fn macos_boundary_allows_the_synthetic_workspace_but_denies_checkout_data() {
    let checkout = Room::new().unwrap();
    let isolated = Room::new().unwrap();
    let sample = isolated.0.join("sample.txt");
    let private = checkout.0.join("private.txt");
    fs::write(&sample, "synthetic input").unwrap();
    fs::write(&private, "checkout input").unwrap();
    let allow = sandbox_command("/bin/cat", &isolated, &checkout.0)
        .unwrap()
        .arg(&sample)
        .output()
        .unwrap();
    assert!(allow.status.success());
    assert_eq!(allow.stdout, b"synthetic input");
    let blocked = sandbox_command("/bin/cat", &isolated, &checkout.0)
        .unwrap()
        .arg(&private)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(blocked.stdout.is_empty());
    let blocked = sandbox_command("/usr/bin/touch", &isolated, &checkout.0)
        .unwrap()
        .arg(checkout.0.join("new.txt"))
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(!checkout.0.join("new.txt").exists());

    // A native stub needs no interpreter escape hatch in the production process policy.
    let c = isolated.0.join("fixture.c");
    let executable = isolated.0.join("agy");
    fs::write(&c, format!(r#"
#include <stdio.h>
#include <unistd.h>
int main(void) {{
    char cwd[4096], result[4096];
    if (!getcwd(cwd, sizeof cwd)) return 1;
    printf("{{\"event\":\"init\",\"conversation_id\":\"{FIRST}\",\"init\":{{\"cwd\":\"%s\",\"permission_mode\":\"strict\"}}}}\n", cwd);
    fflush(stdout);
    while (fgets(result, sizeof result, stdin)) {{}}
    puts("{{\"event\":\"result\",\"result\":{{\"conversation_id\":\"{FIRST}\",\"status\":\"SUCCESS\",\"response\":\"synthetic response\"}}}}");
}}
"#)).unwrap();
    assert!(Command::new("/usr/bin/cc")
        .arg(&c)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap()
        .success());
    let adapter = Adapter::new(executable.to_string_lossy().into());
    let mut request = Fixture::new().request(Action::DraftComment);
    request.cwd = checkout.0.clone();
    let result = adapter
        .run(request, "synthetic input", &Cancellation::default())
        .unwrap();
    assert_eq!(result.text.as_deref(), Some("synthetic response"));
}

#[cfg(target_os = "macos")]
pub(super) const LOOPBACK_RULES: &str = r#"(deny network-outbound)(allow network-outbound (remote ip "localhost:*"))"#;

#[cfg(target_os = "macos")]
pub(super) fn loopback_fixture() -> bool {
    std::env::var_os("REVIEW_BUDDY_TEST_AGY_LOOPBACK").is_some()
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires installed agy, loopback TCP, and the macOS process sandbox"]
fn installed_agy_uses_the_gemini_key_and_effort_over_loopback() {
    use std::net::TcpListener;

    const TEST: &str = "ai::antigravity::tests::installed_agy_uses_the_gemini_key_and_effort_over_loopback";
    const KEY: &str = "fake-review-buddy-loopback-key";
    const REPLY: &str = "Synthetic reply from loopback.";
    const EXEC_ENV: &str = "REVIEW_BUDDY_TEST_AGY_LOOPBACK";

    if !loopback_fixture() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (observed, received) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&stream);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let target = first.split_ascii_whitespace().nth(1).unwrap();
                let mut authenticated = target
                    .split_once('?')
                    .is_some_and(|(_, query)| query.split('&').any(|kv| kv.strip_prefix("key=") == Some(KEY)));
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    if name.eq_ignore_ascii_case("x-goog-api-key") {
                        authenticated |= value.trim() == KEY;
                    }
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let budget = body["generationConfig"]["thinkingConfig"]["thinkingBudget"].as_u64();
                observed
                    .send((target.split('?').next().unwrap().to_string(), authenticated, budget))
                    .unwrap();
                let event = json!({
                    "candidates": [{"content": {"role": "model", "parts": [{"text": REPLY}]}, "finishReason": "STOP"}],
                    "usageMetadata": {"promptTokenCount": 1, "candidatesTokenCount": 1, "totalTokenCount": 2}
                });
                let body = format!("data: {event}\n\n");
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });

        let agy = std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .map(|dir| dir.join("agy"))
            .find(|path| path.is_file())
            .unwrap()
            .canonicalize()
            .unwrap();
        let home = Room::new().unwrap();
        let config = home.0.join(".gemini/antigravity-cli");
        fs::create_dir_all(&config).unwrap();
        let settings = r#"{"modelProvider":"gemini","disableTelemetry":true}"#;
        fs::write(config.join("settings.json"), settings).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--ignored", "--nocapture"])
            .env_clear()
            .env("HOME", &home.0)
            .env("PATH", "/usr/bin:/bin")
            .env(EXEC_ENV, agy)
            .env("GEMINI_API_KEY", KEY)
            .env("GOOGLE_GEMINI_BASE_URL", endpoint)
            .env("GOOGLE_API_KEY", "not-an-agy-variable")
            .status()
            .unwrap();
        assert!(status.success());
        for _ in 0..2 {
            let (target, authenticated, budget) = received.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(target, "/v1beta/models/gemini-3.1-pro-preview:streamGenerateContent");
            assert!(authenticated);
            assert_eq!(budget, Some(1024));
        }
        assert_eq!(fs::read_to_string(config.join("settings.json")).unwrap(), settings);
        assert!(!home.0.join(".gemini/config/projects").exists());
        return;
    }

    let agy = std::env::var(EXEC_ENV).unwrap();
    let adapter = Adapter::new(agy);
    let checkout = Room::new().unwrap();
    let request = |resume_session_id| RunRequest {
        action: Action::Discuss,
        profile: Profile {
            provider: Provider::Antigravity,
            model: Some("gemini-3.1-pro-high".into()),
            effort: Some("low".into()),
        },
        cwd: checkout.0.clone(),
        resume_session_id,
        fork_session: false,
        system_prompt: None,
        json_schema: None,
    };
    let room = Room::new().unwrap();
    let discovery = Room::new().unwrap();
    for command in [
        adapter.discovery_command(&discovery).unwrap(),
        adapter.command(&room, &checkout.0).unwrap(),
    ] {
        assert!(command.get_envs().all(|(name, _)| name != "GOOGLE_API_KEY"));
    }
    let result = adapter
        .run(
            request(None),
            "Return the synthetic loopback response.",
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(result.text.as_deref().map(str::trim), Some(REPLY));
    assert_eq!(result.effective_model.as_deref(), Some("gemini-3.1-pro-low"));
    assert_eq!(result.effective_effort.as_deref(), Some("low"));
    let resumed = adapter
        .run(
            request(result.session_id.clone()),
            "Continue the synthetic conversation.",
            &Cancellation::default(),
        )
        .unwrap();
    assert_eq!(resumed.session_id, result.session_id);
    assert_eq!(resumed.text.as_deref().map(str::trim), Some(REPLY));
}
