use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use review_buddy_core::ai::{
    self, Cancellation, Effort, Model, OutputSink, Profile, Provider, ProviderAdapter, ProviderError, RunRequest,
    RunResult, Session, SessionOutput,
};
use review_buddy_core::{DiffSide, FixStatus};
use serde_json::json;

use crate::pr_store::TaskState;
use crate::services::Catalog;
use crate::tests::support::{self, Opts};

use super::*;

struct Probe {
    provider: Provider,
    requests: Arc<Mutex<Vec<RunRequest>>>,
    session: Arc<Mutex<Option<OutputSink>>>,
    error: Mutex<Option<ProviderError>>,
}

impl ProviderAdapter for Probe {
    fn catalog(&self, _: &Path) -> Result<Vec<Model>, ProviderError> {
        Ok(vec![
            Model {
                id: "fixture/model".into(),
                label: "Fixture model".into(),
                effort: Effort::Levels(vec!["high".into()]),
            },
            Model { id: "fixture/fixed".into(), label: "Fixed model".into(), effort: Effort::Fixed },
        ])
    }

    fn supports(&self, _: ai::Action) -> Result<(), ProviderError> {
        Ok(())
    }

    fn session(&self, request: RunRequest, sink: OutputSink) -> Result<Box<dyn Session>, ProviderError> {
        self.record(request);
        *self.session.lock().unwrap() = Some(sink);
        Ok(Box::new(ProbeSession(self.session.clone())))
    }

    fn run(&self, request: RunRequest, prompt: &str, _: &Cancellation) -> Result<RunResult, ProviderError> {
        let action = request.action;
        self.record(request);
        if let Some(error) = self.error.lock().unwrap().take() {
            return Err(error);
        }
        let mut result = reply();
        match action {
            ai::Action::Summary | ai::Action::PreReview => {
                assert!(prompt.contains("<pr_diff>") && prompt.contains("</pr_diff>"));
                result.structured_output = Some(match action {
                    ai::Action::Summary => {
                        json!({"summary":"Synthetic summary","readingOrder":[],"risks":[]})
                    }
                    _ => json!({"findings":[]}),
                });
            }
            ai::Action::DraftComment => result.text = Some("Synthetic draft".into()),
            _ => panic!("unexpected one-shot action {action:?}"),
        }
        Ok(result)
    }
}

impl Probe {
    fn record(&self, request: RunRequest) {
        assert_eq!(request.profile.provider, self.provider);
        let structured = matches!(request.action, ai::Action::Summary | ai::Action::PreReview);
        assert_eq!(request.json_schema.is_some(), structured);
        self.requests.lock().unwrap().push(request);
    }

    fn emit(&self, result: RunResult) {
        self.session.lock().unwrap().as_ref().unwrap()(SessionOutput::Event(ai::Event::Result(result)));
    }
}

struct ProbeSession(Arc<Mutex<Option<OutputSink>>>);

impl Session for ProbeSession {
    fn send(&self, _: &str) -> Result<(), ProviderError> {
        Ok(())
    }
    fn interrupt(&self) {
        self.0.lock().unwrap().as_ref().unwrap()(SessionOutput::Event(ai::Event::Result(RunResult {
            subtype: "cancelled".into(),
            ..Default::default()
        })));
    }
    fn terminate(&self) {}
}

fn reply() -> RunResult {
    RunResult {
        session_id: Some("synthetic-session".into()),
        text: Some("Synthetic answer".into()),
        effective_model: Some("reported-model".into()),
        effective_effort: Some("reported-effort".into()),
        ..Default::default()
    }
}

fn selected(provider: Provider) -> Profile {
    Profile { provider, model: Some("fixture/model".into()), effort: Some("high".into()) }
}

fn app(h: &mut support::Harness) -> Harness {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = ReviewBuddyApp::headless(&ctx, DiffShape::SMALL);
    std::mem::swap(&mut app.state, &mut h.app);
    std::mem::swap(&mut app.jobs, &mut h.rx);
    Harness { ctx, app, time: 0.0, pointer: None, screen: SCREEN, first_frame_jumps: vec![] }
}

fn store(h: &mut Harness) -> &mut crate::pr_store::PRStore {
    h.app.state.current_pr_mut().unwrap()
}

#[test]
fn codeowners_tree_jumps_comments_and_marks_viewed_on_the_original_file() {
    let mut h = Harness::new(&[], false);
    h.click("Code owner ▾");
    h.click("@Octocat");

    for (name, path) in [
        ("File1.swift", "Sources/Module0/Feature1/File1.swift"),
        ("File0.ts", "Sources/Module0/Feature0/File0.ts"),
    ] {
        let p = center(&h.frame(vec![]).texts[name][0]);
        h.move_to(Some(p));
        h.button(p, true);
        h.button(p, false);
        let snap = h.frame(vec![]);
        let s = store(&mut h);
        assert_eq!(s.files()[s.current_file].path(), path, "tree jump");

        // Select the first added line using its painted number in the diff gutter.
        let header = center(&snap.texts[path][0]);
        let line = snap.texts["13"].iter().map(center)
            .filter(|p| p.x < header.x && (header.y..header.y + 385.0).contains(&p.y))
            .filter(|p| p.x > header.x - 170.0)
            .max_by(|a, b| a.x.total_cmp(&b.x).then_with(|| b.y.total_cmp(&a.y))).unwrap();
        h.move_to(Some(line));
        h.button(line, true);
        h.button(line, false);
        let selection = store(&mut h).selection.as_ref().unwrap();
        assert_eq!((&*selection.path, selection.side, selection.start), (path, DiffSide::Right, 13));
        key(&mut h, egui::Key::C, Modifiers::NONE);
        h.frame(vec![Event::Text(format!("Review {name}"))]);
        h.click("Add single comment");
        h.frame(vec![]);
        assert!(store(&mut h).threads.values().any(|t| t.path == path && t.line == Some(13)
            && t.comments.iter().any(|c| c.body == format!("Review {name}"))));

        key(&mut h, egui::Key::V, Modifiers::NONE);
        assert!(store(&mut h).viewed.contains(path));
        if name == "File1.swift" {
            assert_eq!(store(&mut h).viewed.len(), 1);
            key(&mut h, egui::Key::J, Modifiers::NONE);
            let s = store(&mut h);
            assert!(s.files()[s.current_file].path().ends_with("/File2.swift"));
            h.click("Clear");
        }
    }
    assert_eq!(store(&mut h).viewed.len(), 2);
}

#[test]
fn codeowners_filter_does_not_change_summary_or_pre_review_input() {
    use review_buddy_core::support::synthetic::SyntheticDiff;

    let mut fixture = support::Harness::new();
    fixture.load();
    let probe = fixture.one_shot.clone();
    probe.set_structured(r#"{"summary":"all files","readingOrder":[],"risks":[],"findings":[]}"#);
    let mut h = app(&mut fixture);
    h.click("Code owner ▾");
    h.click("@Octocat");
    assert_eq!(store(&mut h).options.hidden_files.len(), 4);

    let canonical = SyntheticDiff::make(support::TEST_SHAPE);
    palette(&mut h, "Summarize pull request");
    h.frame(vec![]);
    let input = |prompt: String| prompt.split_once("<pr_diff>\n").unwrap().1
        .strip_suffix("\n</pr_diff>").unwrap().to_string();
    assert_eq!(input(probe.last_prompt()), canonical);

    let overview = center(&h.frame(vec![]).texts["Summary"][0]);
    h.move_to(Some(overview));
    h.button(overview, true);
    h.button(overview, false);
    click(&mut h, "✨ Run pre-review");
    h.frame(vec![]);
    assert_eq!(probe.configs().len(), 2);
    assert_eq!(input(probe.last_prompt()), canonical);
    assert_eq!(store(&mut h).options.hidden_files.len(), 4);
}

#[test]
fn codeowners_menu_keeps_prs_separate_and_distinguishes_denied_from_missing() {
    use review_buddy_core::{PRRef, github::client::GitHubError};

    let mut fixture = support::Harness::new();
    fixture.load();
    let demo = fixture.demo.clone();
    let mut h = app(&mut fixture);
    let first = h.app.state.current.clone().unwrap();
    h.click("Code owner ▾");
    h.click("@Octocat");
    assert_eq!(store(&mut h).options.hidden_files.len(), 4);

    let second = PRRef::new("other", "project", 2);
    demo.set_detail(|d| d.pr_ref = second.clone());
    demo.set_codeowners(Err(GitHubError::Http(403, "Denied".into())));
    h.app.state.open(second);
    h.click("Code owner ▾");
    let denied = h.settle();
    assert!(denied.texts.contains_key("Could not load CODEOWNERS"));
    assert!(!denied.texts.contains_key("Unowned"));
    assert!(!denied.texts.contains_key("@Octocat"));
    assert!(store(&mut h).options.hidden_files.is_empty());

    demo.set_codeowners(Ok(None));
    h.click("Retry");
    let missing = h.settle();
    assert!(missing.texts.contains_key("No CODEOWNERS file on the base commit"));
    assert!(missing.texts.contains_key("Unowned"));
    h.click("Unowned");
    assert!(store(&mut h).options.hidden_files.is_empty());

    h.app.state.open(first);
    let original = h.settle();
    assert!(original.texts.contains_key("@Octocat"));
    assert!(original.texts.contains_key("2 of 6 files"));
    assert_eq!(store(&mut h).options.hidden_files.len(), 4);
}

fn key(h: &mut Harness, key: egui::Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        h.frame(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
    }
}

fn click(h: &mut Harness, label: &str) -> egui::FullOutput {
    let snap = h.frame(vec![]);
    let targets: Vec<_> = snap.nodes.iter().filter(|(_, n)| n.label == label && n.clickable).collect();
    assert_eq!(
        targets.len(),
        1,
        "expected one {label:?}; clickable labels: {:?}",
        snap.nodes.values().filter(|n| n.clickable).map(|n| &n.label).collect::<Vec<_>>()
    );
    h.frame_output(vec![action(Action::Click, *targets[0].0)])
}

fn palette(h: &mut Harness, query: &str) {
    key(h, egui::Key::K, Modifiers::COMMAND);
    assert!(h.app.state.ui.show_palette);
    h.frame(vec![Event::Text(query.into())]);
    key(h, egui::Key::Enter, Modifiers::NONE);
    assert!(!h.app.state.ui.show_palette);
}

fn probe(provider: Provider) -> Arc<Probe> {
    Arc::new(Probe { provider, requests: Arc::default(), session: Arc::default(), error: Mutex::default() })
}

fn wait_for_catalog(services: &crate::services::Services, ctx: &egui::Context, provider: Provider, cwd: &Path) {
    services.refresh_catalog(&crate::rt::Wake::from_egui(ctx), provider, cwd);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(services.catalog(provider, cwd), Some(Catalog::Loaded(_))) {
        assert!(Instant::now() < deadline, "fixture model catalog never loaded");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn five_native_actions_use_the_selected_profile_for_every_provider() {
    for provider in Provider::ALL {
        let probe = probe(provider);
        let mut fixture = support::Harness::with_adapters(Opts::default(), |services| {
            services.adapters.insert(provider, probe.clone());
        });
        fixture.load();
        let git = fixture.worktrees.clone();
        let mut h = app(&mut fixture);
        let profile = selected(provider);
        let s = store(&mut h);
        s.ai_overrides.insert(ai::Action::Summary, profile.clone().into());
        s.ai_overrides.insert(ai::Action::PreReview, profile.clone().into());
        palette(&mut h, "Summarize pull request");
        // The Summary row in the file tree paints its own text.
        let overview = center(&h.frame(vec![]).texts["Summary"][0]);
        h.move_to(Some(overview));
        h.button(overview, true);
        h.button(overview, false);
        click(&mut h, "✨ Run pre-review");
        h.frame(vec![]);
        assert_eq!(store(&mut h).summary.as_ref().unwrap().summary, "Synthetic summary");
        assert_eq!(store(&mut h).findings_run.as_ref().unwrap().key.profile, profile);
        // Return to the diff, then use the real shortcut and Enter send.
        click(&mut h, "Files");
        store(&mut h).select(0, DiffSide::Right, 13, false, None);
        key(&mut h, egui::Key::D, Modifiers::NONE);
        let id = store(&mut h).active_discuss_id.clone().unwrap();
        for action in [ai::Action::Discuss, ai::Action::Fix, ai::Action::DraftComment] {
            store(&mut h).controller(&id).profiles.insert(action, profile.clone().into());
        }
        h.frame(vec![Event::Text("Synthetic question".into())]);
        key(&mut h, egui::Key::Enter, Modifiers::NONE);
        probe.emit(reply());
        h.frame(vec![]);
        let stamp = store(&mut h).discuss_threads[&id].session_run.as_ref().unwrap();
        assert_eq!(stamp.key.profile, profile);
        assert!(stamp.label().contains("high (requested) → reported-model · reported-effort (reported)"));

        click(&mut h, "Draft comment");
        h.frame(vec![]);
        let s = store(&mut h);
        let generated = s.composers.values().find(|c| c.text == "Synthetic draft").unwrap().id.clone();
        s.update_composer(&generated, "Written by reviewer".into());
        click(&mut h, "Draft comment");
        h.frame(vec![]);
        assert_eq!(store(&mut h).composers[&generated].text, "Written by reviewer");

        click(&mut h, "Fix it");
        h.frame(vec![]);
        git.set_head("synthetic-fix");
        probe.emit(reply());
        h.frame(vec![]);
        let fix = store(&mut h).fix_status(&id).unwrap();
        assert_eq!(fix.status, FixStatus::Committed);
        assert_eq!(fix.commits, ["synthetic-fix"]);
        assert_eq!(git.count("push"), 0);

        {
            let requests = probe.requests.lock().unwrap();
            assert_eq!(
                requests.iter().map(|r| r.action).collect::<Vec<_>>(),
                [
                    ai::Action::Summary,
                    ai::Action::PreReview,
                    ai::Action::Discuss,
                    ai::Action::DraftComment,
                    ai::Action::DraftComment,
                    ai::Action::Fix,
                ]
            );
            assert!(requests.iter().all(|r| r.profile == profile));
            assert!(requests[3].fork_session && requests[4].fork_session);
            assert_eq!(requests[5].resume_session_id, None);
        }

        store(&mut h).controller(&id).input = "Synthetic cancellation".into();
        click(&mut h, "Send");
        h.frame(vec![]);
        assert!(store(&mut h).controller(&id).is_running());
        key(&mut h, egui::Key::Period, Modifiers::COMMAND);
        assert!(!store(&mut h).controller(&id).is_running());
        assert_eq!(store(&mut h).composers[&generated].text, "Written by reviewer");
    }
}

#[test]
fn automatic_actions_snapshot_settings_and_ignore_manual_overrides() {
    let summary = probe(Provider::OpenCode);
    let review = probe(Provider::Antigravity);
    let mut fixture = support::Harness::with_adapters(Opts::default(), |services| {
        services.adapters.insert(Provider::OpenCode, summary.clone());
        services.adapters.insert(Provider::Antigravity, review.clone());
    });
    fixture.load();
    let summary_profile = selected(Provider::OpenCode);
    let review_profile = selected(Provider::Antigravity);
    fixture.services.update_settings(|s| {
        s.auto_summarize = true;
        s.auto_pre_review_max_lines = 100;
        s.ai_actions.insert(ai::Action::Summary, summary_profile.clone().into());
        s.ai_actions.insert(ai::Action::PreReview, review_profile.clone().into());
    });
    for action in [ai::Action::Summary, ai::Action::PreReview] {
        fixture.s().ai_overrides.insert(action, selected(Provider::Codex).into());
    }
    fixture.s().auto_run_ai();
    fixture.services.update_settings(|s| s.ai_actions.clear());
    fixture.drain();
    assert_eq!(summary.requests.lock().unwrap()[0].profile, summary_profile);
    assert_eq!(review.requests.lock().unwrap()[0].profile, review_profile);
    fixture.act(|s| s.auto_run_ai());
    assert_eq!(summary.requests.lock().unwrap().len(), 1);
    assert_eq!(review.requests.lock().unwrap().len(), 1);
    assert_eq!(fixture.one_shot.configs().len(), 0);
}

#[test]
fn settings_ai_script_opens_the_profile_controls() {
    let adapter = probe(Provider::Codex);
    let mut fixture = support::Harness::with_adapters(Opts::default(), |services| {
        services.adapters.insert(Provider::Codex, adapter.clone());
    });
    fixture.load();
    let mut h = app(&mut fixture);
    let ctx = h.ctx.clone();
    let mut runner = ScriptRunner::script("", std::env::temp_dir());
    let mut command = |h: &mut Harness, parts: &[&str]| {
        let parts: Vec<_> = parts.iter().map(|s| s.to_string()).collect();
        h.app.run_command(&ctx, &mut runner, &parts, &mut 0.0);
        h.settle()
    };
    let ai = command(&mut h, &["settings", "ai"]);
    for label in ["Default AI profile", "Profiles by action"] {
        assert!(ai.texts.contains_key(label), "Settings AI lacks {label}");
    }
    for action in ai::Action::ALL {
        assert!(ai.nodes.values().any(|n| n.label == action.label() && n.clickable));
    }
    command(&mut h, &["settings", "off"]);
    assert!(!h.app.state.ui.show_settings);
    command(&mut h, &["settings"]);
    assert!(h.app.state.ui.show_settings);

    click(&mut h, "Claude Code");
    click(&mut h, "Codex");
    wait_for_catalog(&fixture.services, &h.ctx, Provider::Codex, &std::env::temp_dir());
    click(&mut h, "Provider default");
    click(&mut h, "Fixture model");
    click(&mut h, "Default effort");
    click(&mut h, "high");
    assert_eq!(fixture.services.settings().global_ai_profile(), selected(Provider::Codex));
    assert!(adapter.requests.lock().unwrap().is_empty());
}

#[test]
fn invalid_effort_and_provider_failure_use_copyable_diagnostics_without_losing_summary() {
    let provider = Provider::Codex;
    let probe = probe(provider);
    let mut fixture = support::Harness::with_adapters(Opts::default(), |services| {
        services.adapters.insert(provider, probe.clone());
    });
    fixture.load();
    let mut h = app(&mut fixture);
    let mut profile = Profile { provider, ..Default::default() };
    store(&mut h).ai_overrides.insert(ai::Action::Summary, profile.clone().into());
    palette(&mut h, "Summarize pull request");
    let requests = probe.requests.lock().unwrap();
    assert_eq!(requests[0].profile, profile);
    drop(requests);
    let old = store(&mut h).summary.as_ref().unwrap().run.clone();
    let cwd = store(&mut h).worktree().unwrap().path;
    let services = store(&mut h).services.clone();
    wait_for_catalog(&services, &h.ctx, provider, &cwd);
    profile.model = Some("fixture/fixed".into());
    profile.effort = Some("high".into());
    store(&mut h).ai_overrides.insert(ai::Action::Summary, profile.clone().into());
    palette(&mut h, "Summarize pull request");
    assert!(matches!(&store(&mut h).summary_state, TaskState::AiFailed(err) if
        err.stage == "selection" && matches!(err.error, ProviderError::Unsupported(_))));
    assert_eq!(probe.requests.lock().unwrap().len(), 1);
    assert_eq!(store(&mut h).summary.as_ref().unwrap().run, old);

    profile.effort = None;
    store(&mut h).ai_overrides.insert(ai::Action::Summary, profile.clone().into());
    *probe.error.lock().unwrap() =
        Some(ProviderError::Failed("Rate limit. Private token WHOLLY_SYNTHETIC_SECRET. Exit code 9.".into()));
    palette(&mut h, "Summarize pull request");
    let output = click(&mut h, "Copy error details");
    let copied = output
        .platform_output
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
        .expect("error button must copy diagnostics");
    for expected in
        ["Provider: Codex", "Model: fixture/fixed", "Effort: provider default", "Stage: provider", "Exit code: 9"]
    {
        assert!(copied.contains(expected), "{copied}");
    }
    assert!(!copied.contains("WHOLLY_SYNTHETIC_SECRET"));
    assert_eq!(probe.requests.lock().unwrap()[1].profile, profile);
    assert_eq!(store(&mut h).summary.as_ref().unwrap().run, old);
}
