//! Port of `Tests/ReviewBuddyUITests/AITests.swift`: Discuss threads, summary,
//! pre-review and the Discuss controller.

use std::sync::atomic::Ordering;

use review_buddy_core::ai::{Action, Profile, Provider};
use review_buddy_core::claude::prompts;
use review_buddy_core::claude::session::{ClaudeError, SessionOutput};
use review_buddy_core::claude::stream_events::{ClaudeEvent, ContentBlock, ToolResult};
use review_buddy_core::claude::transcript::Role;
use review_buddy_core::diff::layout::InlineBlockKind;
use review_buddy_core::language::{AiResponseLanguage, InterfaceLanguage, Language};
use review_buddy_core::persistence::AppSettings;
use review_buddy_core::*;

use super::support::*;
use crate::discuss::clean_draft;
use crate::pr_store::TaskState;

// MARK: - Discuss threads on the store

#[test]
fn start_discuss_anchors_and_activates() {
    let mut h = Harness::new();
    h.load();
    let p1 = h.path(1);
    let s = h.s();
    s.select(1, DiffSide::Right, 12, false, None);
    s.select(1, DiffSide::Right, 13, true, None);
    let id = s.start_discuss(None, None).unwrap();
    let t = s.discuss_threads[&id].clone();
    assert_eq!(t.anchor, CodeAnchor::new(p1.clone(), DiffSide::Right, 12, 13));
    assert_eq!(t.commit_sha, s.detail.as_ref().unwrap().head_oid);
    assert_eq!(t.anchor_text_hash, DiscussThread::hash_lines(&s.lines_for(&t.anchor)));
    assert_eq!(s.active_discuss_id.as_deref(), Some(id.as_str()));
    assert!(s.selection.is_none());
    assert!(s.layout.as_ref().unwrap().blocks.iter().any(|b| b.id == id && b.kind == InlineBlockKind::Discuss));
    assert!(h.discuss_paths().contains(&p1));
    // Left-side anchors use the base commit.
    std::thread::sleep(std::time::Duration::from_millis(2)); // distinct created_at
    let s = h.s();
    let left = s.start_discuss(Some(CodeAnchor::new(p1, DiffSide::Left, 13, 13)), None).unwrap();
    assert_eq!(s.discuss_threads[&left].commit_sha, s.detail.as_ref().unwrap().base_oid);
    assert_eq!(s.sorted_discuss_threads().first().map(|t| t.id.clone()), Some(left));
    // Worktree is warmed in the background.
    h.drain();
    assert!(h.worktrees.calls().contains(&"ensureWorktree".into()));
}

#[test]
fn start_discuss_without_anchor_returns_none() {
    let mut h = Harness::new();
    h.load();
    assert!(h.s().start_discuss(None, None).is_none());
}

#[test]
fn delete_discuss_removes_everything() {
    let mut h = Harness::new();
    h.load();
    let a = h.anchor(0, 13);
    let id = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
    let s = h.s();
    s.controller(&id);
    s.delete_discuss(&id);
    assert!(!s.discuss_threads.contains_key(&id));
    assert!(!s.controllers.contains_key(&id));
    assert!(s.active_discuss_id.is_none());
    assert!(!s.layout.as_ref().unwrap().blocks.iter().any(|b| b.id == id));
    assert!(h.discuss_paths().is_empty());
}

fn seed_thread(h: &mut Harness, line: i64, text: &[String]) -> DiscussThread {
    let a = h.anchor(0, line);
    let t = DiscussThread::new(pr_ref(), a, "oldsha", DiscussThread::hash_lines(text));
    h.s().update_discuss_thread(t.clone());
    t
}

#[test]
fn remap_same_text_updates_commit() {
    let mut h = Harness::new();
    h.load();
    let a = h.anchor(0, 13);
    let lines = h.s().lines_for(&a);
    let t = seed_thread(&mut h, 13, &lines);
    h.act(|s| s.remap_discuss_threads());
    let s = h.s();
    assert_eq!(s.discuss_threads[&t.id].commit_sha, s.detail.as_ref().unwrap().head_oid);
    assert_eq!(s.discuss_threads[&t.id].status, DiscussStatus::Active);
}

#[test]
fn remap_moves_anchor_with_worktree_diff() {
    let mut h = Harness::new();
    h.load();
    h.ensure_worktree().unwrap();
    // Two lines inserted after line 5 → old line 13 is now 15.
    *h.worktrees.path_diff.lock().unwrap() = "--- a/x\n+++ b/x\n@@ -5,0 +6,2 @@\n+a\n+b\n".into();
    let t = seed_thread(&mut h, 13, &["something else".into()]);
    h.s().remap_discuss_threads();
    let jobs = h.take_jobs();
    let mut latest = t.clone();
    latest.session_id = Some("new-session".into());
    h.s().update_discuss_thread(latest);
    h.apply(jobs);
    let p0 = h.path(0);
    let s = h.s();
    assert_eq!(s.discuss_threads[&t.id].commit_sha, s.detail.as_ref().unwrap().head_oid);
    assert_eq!(s.discuss_threads[&t.id].anchor.start_line, 15);
    assert_eq!(s.discuss_threads[&t.id].session_id.as_deref(), Some("new-session"));
    assert!(h.worktrees.calls().contains(&format!("diffPath:{p0}")));
}

#[test]
fn remap_marks_outdated_when_line_changed() {
    let mut h = Harness::new();
    h.load();
    h.ensure_worktree().unwrap();
    *h.worktrees.path_diff.lock().unwrap() = "--- a/x\n+++ b/x\n@@ -13 +13 @@\n-old\n+new\n".into();
    let t = seed_thread(&mut h, 13, &["something else".into()]);
    h.act(|s| s.remap_discuss_threads());
    let s = h.s();
    assert_eq!(s.discuss_threads[&t.id].status, DiscussStatus::Outdated);
    // Outdated threads render at the end of their file.
    let b = s.layout.as_ref().unwrap().blocks.iter().find(|b| b.id == t.id).unwrap();
    assert_eq!(b.line, -1);
}

#[test]
fn remap_without_worktree_leaves_thread() {
    let mut h = Harness::new();
    h.load();
    let t = seed_thread(&mut h, 13, &["different".into()]);
    h.act(|s| s.remap_discuss_threads());
    assert_eq!(h.s().discuss_threads[&t.id].commit_sha, "oldsha");
}

#[test]
fn remap_does_not_move_the_pin_if_git_diff_fails() {
    let mut h = Harness::new();
    h.load();
    h.ensure_worktree().unwrap();
    h.worktrees.path_diff_error.store(true, Ordering::SeqCst);
    let t = seed_thread(&mut h, 13, &["different".into()]);
    h.act(|s| s.remap_discuss_threads());
    assert_eq!(h.s().discuss_threads[&t.id].commit_sha, "oldsha");
}

// MARK: - Summary and pre-review

#[test]
fn summarize_stores_summary() {
    let mut h = Harness::new();
    h.load();
    h.one_shot.set_structured(r#"{"summary":"Does things.","readingOrder":[{"path":"a","reason":"core"}],"risks":[]}"#);
    h.act(|s| s.start_summarize());
    let s = h.s();
    assert_eq!(s.summary_state, TaskState::Idle);
    assert_eq!(s.summary.as_ref().unwrap().summary, "Does things.");
    assert_eq!(s.summary.as_ref().unwrap().head_sha.as_ref(), Some(&s.detail.as_ref().unwrap().head_oid));
    let range = prompts::diff_range(s.detail.as_ref().unwrap());
    let cfg = h.one_shot.last_config();
    assert_eq!(cfg.json_schema.as_deref(), Some(prompts::SUMMARY_SCHEMA));
    assert_eq!(cfg.permission_mode, "plan");
    assert_eq!(cfg.cwd, h.worktrees.dir);
    assert!(h.one_shot.last_prompt().contains(&range));
}

#[test]
fn summarize_falls_back_to_text_and_failures() {
    let mut h = Harness::new();
    h.load();
    h.one_shot.set_text(Some(r#"{"summary":"T","readingOrder":[],"risks":[]}"#));
    h.act(|s| s.start_summarize());
    assert_eq!(h.s().summary.as_ref().unwrap().summary, "T");
    h.one_shot.set_error(Some("rate limited"));
    h.act(|s| s.start_summarize());
    assert!(matches!(&h.s().summary_state, TaskState::AiFailed(err) if err.error.to_string() == "rate limited"));
    assert_eq!(h.s().summary.as_ref().unwrap().summary, "T"); // previous summary kept
    h.one_shot.set_error(None);
    h.one_shot.set_text(Some("not json"));
    h.act(|s| s.start_summarize());
    assert!(matches!(h.s().summary_state, TaskState::AiFailed(_)), "expected decode failure");
}

#[test]
fn large_pinned_diff_reaches_both_actions_in_full_and_provider_limits_preserve_results() {
    let mut h = Harness::new();
    h.load();
    let lines = 24_000;
    let mut diff = format!(
        "diff --git a/large.txt b/large.txt\nnew file mode 100644\n--- /dev/null\n+++ b/large.txt\n@@ -0,0 +1,{lines} @@\n"
    );
    diff.push_str(&format!("+{}\n", "x".repeat(90)).repeat(lines - 1));
    diff.push_str("+This last line must reach the provider.\n");
    assert!(diff.len() > 2 * 1024 * 1024);
    *h.worktrees.compare_diff.lock().unwrap() = diff.as_bytes().to_vec();
    h.one_shot.set_structured(r#"{"summary":"original","readingOrder":[],"risks":[],"findings":[]}"#);

    for (action, start) in [
        (Action::Summary, crate::pr_store::PRStore::start_summarize as fn(&mut crate::pr_store::PRStore)),
        (Action::PreReview, crate::pr_store::PRStore::start_pre_review),
    ] {
        h.act(start);
        let prompt = h.one_shot.last_prompt();
        let sent = prompt.split_once("<pr_diff>\n").unwrap().1.strip_suffix("\n</pr_diff>").unwrap();
        assert!(sent == diff, "the provider did not receive the exact pinned diff");
        let state = match action {
            Action::Summary => &h.s().summary_state,
            _ => &h.s().pre_review_state,
        };
        assert_eq!(*state, TaskState::Idle);
    }

    let summary = h.s().summary.clone();
    let findings_run = h.s().findings_run.clone();
    h.one_shot.set_error(Some("Prompt is too long for the provider's context window."));
    h.act(|s| {
        s.start_summarize();
        s.start_pre_review();
    });
    for (action, state) in [
        (Action::Summary, h.s().summary_state.clone()),
        (Action::PreReview, h.s().pre_review_state.clone()),
    ] {
        let TaskState::AiFailed(failure) = state else { panic!("expected provider error, got {state:?}") };
        assert_eq!(failure.action, action);
        assert_eq!(failure.stage, "provider");
        assert!(failure.message().contains("exceeds the provider's input limit"));
        assert!(failure.diagnostic().contains("exceeds the provider's input limit"));
    }
    assert_eq!(h.one_shot.configs().len(), 4);
    assert_eq!(h.s().summary, summary);
    assert_eq!(h.s().findings_run, findings_run);
}

#[test]
fn missing_claude_fails() {
    let mut h = Harness::with(Opts { claude_path: None, ..Default::default() });
    h.load();
    h.act(|s| s.start_summarize());
    h.act(|s| s.start_pre_review());
    assert!(matches!(h.s().summary_state, TaskState::AiFailed(_)), "summary should fail");
    assert!(matches!(h.s().pre_review_state, TaskState::AiFailed(_)), "pre-review should fail");
    assert!(h.one_shot.configs().is_empty());
}

fn findings_json(h: &mut Harness) -> String {
    let (p0, p1) = (h.path(0), h.path(1));
    format!(
        r#"{{"findings":[
      {{"path":"{p0}","side":"RIGHT","startLine":13,"endLine":13,"severity":"low","title":"Low","body":"b"}},
      {{"path":"{p1}","side":"RIGHT","startLine":13,"endLine":14,"severity":"high","title":"High","body":"b","suggestion":"fixed()"}},
      {{"path":"not/in/diff.swift","side":"RIGHT","startLine":1,"endLine":1,"severity":"high","title":"Ghost","body":"b"}},
      {{"path":"{p0}","side":"LEFT","startLine":14,"endLine":14,"severity":"nit","title":"Nit","body":"b","suggestion":""}}
    ]}}"#
    )
}

fn titles(h: &mut Harness) -> Vec<String> {
    h.s().open_findings().into_iter().map(|f| f.title).collect()
}

#[test]
fn pre_review_filters_and_sorts() {
    let mut h = Harness::new();
    h.load();
    let j = findings_json(&mut h);
    h.one_shot.set_structured(&j);
    h.act(|s| s.start_pre_review());
    assert_eq!(h.s().pre_review_state, TaskState::Idle);
    assert_eq!(titles(&mut h), ["High", "Low", "Nit"]);
    let open = h.s().open_findings();
    assert!(open[0].start_line == 13 && open[0].end_line == 14); // swapped range normalized
    assert_eq!(open[2].suggestion, None); // empty suggestion dropped
    assert_eq!(h.one_shot.last_config().json_schema.as_deref(), Some(prompts::PRE_REVIEW_SCHEMA));
    let n = h.s().layout.as_ref().unwrap().blocks.iter().filter(|b| b.kind == InlineBlockKind::Finding).count();
    assert_eq!(n, 3);
}

#[test]
fn finding_actions() {
    let mut h = Harness::new();
    h.load();
    let j = findings_json(&mut h);
    h.one_shot.set_structured(&j);
    h.act(|s| s.start_pre_review());
    let find = |h: &mut Harness, t: &str| h.s().open_findings().into_iter().find(|f| f.title == t).unwrap();
    let high = find(&mut h, "High");
    h.act(|s| s.accept_finding(&high.id));
    let s = h.s();
    assert_eq!(s.findings[&high.id].state, FindingState::Accepted);
    let composer = s.composers.values().next().unwrap().clone();
    assert_eq!(composer.text, high.comment_body());
    assert!(composer.text.contains("```suggestion\nfixed()\n```"));
    assert_eq!(composer.origin.as_deref(), Some("From AI pre-review"));
    let low = find(&mut h, "Low");
    h.act(|s| s.dismiss_finding(&low.id));
    assert_eq!(h.s().findings[&low.id].state, FindingState::Dismissed);
    assert!(!h.s().layout.as_ref().unwrap().blocks.iter().any(|b| b.id == low.id));
    let nit = find(&mut h, "Nit");
    h.act(|s| s.discuss_finding(&nit.id));
    let s = h.s();
    assert_eq!(s.findings[&nit.id].state, FindingState::Discussed);
    let id = s.active_discuss_id.clone().unwrap();
    assert!(s.controller(&id).input.contains("Nit"));
    assert_eq!(s.discuss_threads[&id].anchor.side, DiffSide::Left);
    // Re-running keeps non-open findings and replaces open ones.
    h.act(|s| s.start_pre_review());
    assert_eq!(h.s().findings.values().filter(|f| f.state != FindingState::Open).count(), 3);
    assert_eq!(h.s().open_findings().len(), 3);
}

#[test]
fn pre_review_failure() {
    let mut h = Harness::new();
    h.load();
    h.one_shot.set_error(Some("nope"));
    h.act(|s| s.start_pre_review());
    assert!(matches!(&h.s().pre_review_state, TaskState::AiFailed(err) if err.error.to_string() == "nope"));
}

#[test]
fn auto_run_ai_when_enabled() {
    let settings = AppSettings {
        auto_summarize: true, auto_pre_review_max_lines: 100_000,
        interface_language: InterfaceLanguage::Russian, ai_response_language: AiResponseLanguage::Interface,
        ..Default::default()
    };
    let mut h = Harness::with(Opts { settings, ..Default::default() });
    h.one_shot.set_structured(r#"{"summary":"auto","readingOrder":[],"risks":[],"findings":[]}"#);
    h.load();
    assert_eq!(h.one_shot.configs().len(), 2);
    let summary = h.s().summary.as_ref().unwrap();
    assert_eq!(summary.summary, "auto");
    assert_eq!(summary.run.as_ref().unwrap().key.response_language, Some(Language::Russian));
    assert_eq!(h.s().findings_run.as_ref().unwrap().key.response_language, Some(Language::Russian));
    h.services.update_settings(|s| s.ai_response_language = AiResponseLanguage::English);
    h.act(|s| s.auto_run_ai());
    assert_eq!(h.one_shot.configs().len(), 2);
    assert_eq!(h.s().findings_run.as_ref().unwrap().key.response_language, Some(Language::Russian));
}

fn language_harness(provider: Provider) -> Harness {
    let settings = AppSettings {
        interface_language: InterfaceLanguage::Russian,
        ai_response_language: AiResponseLanguage::Interface,
        ai_profile: Some(Profile { provider, ..Default::default() }.into()),
        ..Default::default()
    };
    Harness::with_adapters(Opts { settings, ..Default::default() }, |s| {
        let fake = s.adapters[&Provider::Codex].clone();
        s.adapters.insert(Provider::OpenCode, fake.clone());
        s.adapters.insert(Provider::Antigravity, fake);
    })
}

#[test]
fn summary_and_pre_review_pin_language_without_changing_schema_or_diff() {
    for provider in Provider::ALL {
        let mut h = language_harness(provider);
        h.one_shot.set_structured(r#"{"summary":"Описание","readingOrder":[],"risks":[],"findings":[]}"#);
        h.load();
        let diff = h.worktrees.compare_diff.lock().unwrap().clone();
        for language in [Language::Russian, Language::English] {
            if language == Language::English {
                h.services.update_settings(|s| s.ai_response_language = AiResponseLanguage::English);
            }
            h.act(|s| s.start_summarize());
            assert_eq!(h.one_shot.last_config().json_schema.as_deref(), Some(prompts::SUMMARY_SCHEMA));
            let summary = h.one_shot.last_prompt();
            assert!(summary.contains(&format!("use {} for the summary, readingOrder[].reason and risks[].description", language.english_name())));
            h.act(|s| s.start_pre_review());
            assert_eq!(h.one_shot.last_config().json_schema.as_deref(), Some(prompts::PRE_REVIEW_SCHEMA));
            let review = h.one_shot.last_prompt();
            assert!(review.contains(&format!("use {} for the finding titles and body explanations", language.english_name())));
            for prompt in [summary, review] {
                let (instructions, sent) = prompt.split_once("<pr_diff>\n").unwrap();
                assert!(instructions.contains("Keep schema keys, enum values, repository identifiers, paths, code (including suggestions), and quoted original text unchanged"));
                assert_eq!(sent.strip_suffix("\n</pr_diff>").unwrap().as_bytes(), diff);
            }
        }
        let mut state = h.services.store.load(&pr_ref());
        assert_eq!(state.ai_cache.len(), 4);
        for action in [Action::Summary, Action::PreReview] {
            for language in [Language::Russian, Language::English] {
                assert!(state.ai_cache.iter().any(|entry| entry.run().is_some_and(|run|
                    run.key.action == action && run.key.profile.provider == provider && run.key.response_language == Some(language)
                )));
            }
        }
        // Prefer the exact cached language when no result is already displayed.
        state.summary = None;
        state.pre_review = None;
        h.services.update_settings(|s| {
            s.ai_response_language = AiResponseLanguage::Russian;
            s.auto_summarize = true;
            s.auto_pre_review_max_lines = 100_000;
        });
        h.act(move |s| {
            s.apply_local(state);
            s.auto_run_ai();
        });
        assert_eq!(h.one_shot.configs().len(), 4);
        let summary = h.s().summary.as_ref().unwrap().run.as_ref().unwrap();
        assert_eq!(summary.key.response_language, Some(Language::Russian));
        assert_eq!(h.s().findings_run.as_ref().unwrap().key.response_language, Some(Language::Russian));
    }
}

// MARK: - Discuss controller

fn setup() -> (Harness, String) {
    let mut h = Harness::new();
    h.load();
    let a = h.anchor(0, 13);
    let id = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
    (h, id)
}

fn send(h: &mut Harness, id: &str, text: &str) {
    let text = text.to_string();
    h.ctl(id, move |c, s| c.send(s, &text));
}

fn roles(h: &mut Harness, id: &str) -> Vec<Role> {
    h.controller(id).messages().iter().map(|m| m.role).collect()
}

fn last_message(h: &mut Harness, id: &str) -> (Role, String) {
    let m = h.controller(id).messages().last().cloned().expect("no messages");
    (m.role, m.text)
}

#[test]
fn first_message_wraps_context_then_raw() {
    let (mut h, id) = setup();
    // Even if the worktree differs, the prompt uses only the pinned Git blob.
    let p0 = h.path(0);
    let path = h.worktrees.dir.join(&p0);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, (1..=40).map(|i| format!("src {i}")).collect::<Vec<_>>().join("\n")).unwrap();
    send(&mut h, &id, "Why is this here?");
    assert_eq!(h.sessions.count(), 1);
    let session = h.sessions.get(0);
    let sent = session.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("<review_context>"));
    assert!(sent[0].contains("Why is this here?"));
    assert!(sent[0].contains(&p0));
    assert!(sent[0].contains("\ncontent line 13\n"));
    assert!(sent[0].contains("13\tcontent line 13"));
    assert!(!sent[0].contains("src 13"));
    let sha = h.s().discuss_threads[&id].commit_sha.clone();
    assert_eq!(h.worktrees.count(&format!("blob:{sha}:{p0}")), 1);
    assert!(session.turn_active());
    assert!(session.config.append_system_prompt.as_deref().unwrap_or("").contains("Review Buddy"));
    assert_eq!(session.config.cwd, h.worktrees.dir);
    assert!(h.controller(&id).is_running());

    session.reply("Because reasons.", "sess-1");
    h.drain();
    assert!(!h.controller(&id).is_running());
    assert_eq!(roles(&mut h, &id), [Role::User, Role::Assistant]);
    assert_eq!(last_message(&mut h, &id).1, "Because reasons.");
    assert_eq!(h.controller(&id).reducer.session_id(), Some("sess-1"));
    assert!(!session.turn_active());
    // Persisted on the thread.
    assert_eq!(h.s().discuss_threads[&id].session_id.as_deref(), Some("sess-1"));
    assert_eq!(h.s().discuss_threads[&id].messages.len(), 2);

    send(&mut h, &id, "And then?");
    assert_eq!(session.sent().len(), 2);
    assert_eq!(session.sent()[1], "Question:\nAnd then?");
    assert_eq!(h.sessions.count(), 1); // same process reused
    send(&mut h, &id, "   ");
    assert_eq!(session.sent().len(), 2);
}

#[test]
fn language_switch_keeps_discuss_reuse_resume_and_draft_fork() {
    for provider in Provider::ALL {
        let mut h = language_harness(provider);
        h.load();
        let anchor = h.anchor(0, 13);
        let id = h.act(|s| s.start_discuss(Some(anchor), None)).unwrap();
        send(&mut h, &id, "Explain `original_name`.");
        let session = h.sessions.get(0);
        assert!(session.sent()[0].contains("Explain `original_name`."));
        assert!(session.sent()[0].contains("use Russian for the prose that answers the reviewer"));
        session.reply("Ответ.", "test-thread");
        h.drain();

        h.services.update_settings(|s| s.ai_response_language = AiResponseLanguage::English);
        send(&mut h, &id, "Can you elaborate?");
        assert_eq!(h.sessions.count(), 1);
        assert!(session.sent()[1].starts_with("Question:\nCan you elaborate?\n\n"));
        assert!(session.sent()[1].contains("use English for the prose"));
        assert!(!session.sent()[1].contains("use Russian"));
        session.reply("It changes this line.", "test-thread");
        h.drain();
        session.emit(SessionOutput::Exited { status: 0, stderr: String::new() });
        h.drain();

        h.services.update_settings(|s| s.ai_response_language = AiResponseLanguage::Russian);
        send(&mut h, &id, "What about this edge case?");
        let resumed = h.sessions.get(1);
        assert_eq!(resumed.config.resume_session_id.as_deref(), Some("test-thread"));
        assert_eq!(resumed.config.append_system_prompt, session.config.append_system_prompt);
        assert!(!resumed.config.append_system_prompt.as_deref().unwrap().contains("For this response only"));
        assert!(resumed.sent()[0].starts_with("Question:\nWhat about this edge case?\n\n"));
        assert!(resumed.sent()[0].contains("use Russian for the prose"));
        resumed.reply("Риск есть.", "test-thread");
        h.drain();

        h.services.update_settings(|s| s.ai_response_language = AiResponseLanguage::English);
        h.one_shot.set_text(Some("Please keep this check.\n\n```suggestion\noriginal_name();\n```"));
        h.ctl(&id, |c, s| c.convert_to_comment(s));
        let cfg = h.one_shot.last_config();
        assert_eq!(cfg.resume_session_id.as_deref(), Some("test-thread"));
        assert!(cfg.fork_session);
        assert_eq!(cfg.append_system_prompt, resumed.config.append_system_prompt);
        assert!(h.one_shot.last_prompt().contains("use English for the prose of the draft comment"));
        assert!(h.s().composers.values().any(|c| c.text.contains("```suggestion\noriginal_name();\n```")));
        assert_eq!(h.controller(&id).draft_run.as_ref().unwrap().key.response_language, Some(Language::English));
        let thread = &h.s().discuss_threads[&id];
        assert_eq!(thread.session_run.as_ref().unwrap().key.response_language, Some(Language::Russian));
        assert_eq!(thread.messages.iter().find(|m| m.role == Role::User).unwrap().text, "Explain `original_name`.");

        h.services.update_settings(|s| s.ai_response_language = AiResponseLanguage::Automatic);
        send(&mut h, &id, "One last thing.");
        assert_eq!(h.sessions.count(), 2);
        assert_eq!(resumed.sent()[1], "Question:\nOne last thing.");
    }
}

#[test]
fn discuss_left_uses_pinned_merge_base_and_old_path() {
    let (mut h, _) = setup();
    let head = h.s().detail.as_ref().unwrap().head_oid.clone();
    let path = h.path(0);
    let id = h.act(|s| s.start_discuss(Some(CodeAnchor::new(path, DiffSide::Left, 2, 2)), None)).unwrap();
    let mut thread = h.s().discuss_threads[&id].clone();
    assert_eq!(thread.left_head_sha.as_deref(), Some(head.as_str()));
    thread.old_path = Some("old-name".into());
    let base = thread.commit_sha.clone();
    h.s().update_discuss_thread(thread);
    h.s().detail.as_mut().unwrap().head_oid = "not-the-anchor-head".into();
    send(&mut h, &id, "What changed?");
    assert_eq!(h.worktrees.count(&format!("mergeBase:{base}:{head}")), 1);
    assert_eq!(h.worktrees.count("blob:merge-base:old-name"), 1);
    let prompt = &h.sessions.get(0).sent()[0];
    assert!(prompt.contains("Selected: old-name lines 2-2"));
    assert!(prompt.contains("2\tcontent line 2"));
}

#[test]
fn discuss_never_falls_back_to_checkout_when_git_cannot_read_the_blob() {
    let (mut h, id) = setup();
    *h.worktrees.file_contents_error.lock().unwrap() = Some("missing blob".into());
    send(&mut h, &id, "Explain it.");
    assert_eq!(h.sessions.count(), 0);
    assert_eq!(last_message(&mut h, &id), (Role::Error, "Claude Code · Discuss · missing blob".into()));
}

#[test]
fn streaming_events_and_tool_calls() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    let s = h.sessions.get(0);
    s.event(ClaudeEvent::TextDelta { message_id: None, text: "Hel".into() });
    s.event(ClaudeEvent::TextDelta { message_id: None, text: "lo".into() });
    h.drain();
    let last = h.controller(&id).messages().last().cloned().unwrap();
    assert_eq!(last.text, "Hello");
    assert!(last.is_streaming);
    s.event(ClaudeEvent::Assistant {
        message_id: "m".into(),
        blocks: vec![
            ContentBlock::Text("Hello!".into()),
            ContentBlock::ToolUse { id: "t1".into(), name: "Read".into(), input: r#"{"file_path":"/a/b.go"}"#.into() },
        ],
    });
    s.event(ClaudeEvent::ToolResults(vec![ToolResult::new("t1", "file", false)]));
    h.drain();
    let msgs = h.controller(&id).messages().to_vec();
    assert!(msgs.iter().any(|m| m.role == Role::Tool && m.tool_result.as_deref() == Some("file")));
    assert_eq!(msgs.iter().find(|m| m.role == Role::Assistant).unwrap().text, "Hello!");
}

#[test]
fn process_exit_shows_error() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    h.sessions.get(0).emit(SessionOutput::Exited { status: 1, stderr: "auth expired".into() });
    h.drain();
    assert_eq!(last_message(&mut h, &id), (Role::Error, "Claude Code · Discuss · auth expired Exit code 1.".into()));
    assert!(!h.controller(&id).is_running());
    // Next send starts a new session (resume with the old id when known).
    send(&mut h, &id, "again");
    assert_eq!(h.sessions.count(), 2);
}

#[test]
fn send_fails_when_worktree_fails() {
    let mut h = Harness::new();
    *h.worktrees.ensure_error.lock().unwrap() = Some("no git".into());
    h.load();
    let a = h.anchor(0, 13);
    let id = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
    send(&mut h, &id, "q");
    assert_eq!(last_message(&mut h, &id), (Role::Error, "Claude Code · Discuss · no git".into()));
    assert!(!h.controller(&id).is_running());
}

/// Not in the Swift suite: without git at all the checkout fails synchronously, while the
/// controller is checked out of the store; the error must still reach it.
#[test]
fn send_fails_when_git_is_missing() {
    let mut h = Harness::with(Opts { worktrees: false, ..Default::default() });
    h.load();
    let a = h.anchor(0, 13);
    let id = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
    send(&mut h, &id, "q");
    assert_eq!(last_message(&mut h, &id), (Role::Error, "Claude Code · Discuss · git was not found".into()));
    assert!(!h.controller(&id).is_running());
}

#[test]
fn stop_interrupts() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    assert!(h.controller(&id).can_stop());
    #[cfg(feature = "egui-ui")]
    assert!(!press_discuss_stop_shortcut(&mut h));
    h.ctl(&id, |c, s| c.stop(s));
    assert_eq!(h.sessions.get(0).interrupts.load(Ordering::SeqCst), 1);
    assert_eq!(last_message(&mut h, &id).0, Role::System);
    assert!(!h.controller(&id).reducer.is_running());
    assert!(!h.controller(&id).can_stop());
    assert!(h.controller(&id).is_running());
    h.sessions.get(0).emit(SessionOutput::Exited { status: 0, stderr: String::new() });
    h.drain();
    assert!(!h.controller(&id).is_running());
}

/// Returns whether Discuss left the shortcut available to the rest of the UI.
#[cfg(feature = "egui-ui")]
fn press_discuss_stop_shortcut(h: &mut Harness) -> bool {
    use egui::{Event, Key, Modifiers, RawInput, Rect, Pos2, Vec2};
    let ctx = egui::Context::default();
    let mut panel = crate::ui::discuss_panel::DiscussPanelState::default();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 900.0))),
        modifiers: Modifiers::COMMAND,
        events: vec![Event::Key {
            key: Key::Period, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND,
        }],
        ..Default::default()
    };
    let mut unhandled = false;
    let _ = ctx.run_ui(input, |ui| {
        crate::ui::discuss_panel::discuss_panel(ui, h.s(), &mut panel);
        unhandled |= ui.input_mut(|events| events.consume_key(Modifiers::COMMAND, Key::Period));
    });
    unhandled
}

#[test]
fn completed_provider_cannot_be_stopped_while_local_commit_is_pending() {
    use std::{sync::mpsc::channel, time::Duration};
    let (mut h, id) = setup();
    send(&mut h, &id, "question");
    h.sessions.get(0).reply("Found it.", "reader");
    h.drain();
    h.ctl(&id, |c, s| c.fix_it(s));
    let writer = h.sessions.get(1);
    assert!(h.controller(&id).can_stop());

    let (entered_tx, entered_rx) = channel();
    let (release_tx, release_rx) = channel();
    *h.worktrees.before_commit.lock().unwrap() = Some(Box::new(move || {
        entered_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }));
    let (spawner, completion_rx) = crate::rt::Spawner::new(None);
    let previous_spawner = std::mem::replace(&mut h.s().spawner, spawner);
    h.worktrees.set_head("local-commit");
    writer.reply("Made the changes.", "writer");
    h.drain();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    assert_eq!(h.s().fix_status(&id).unwrap().status, FixStatus::Running);
    assert_eq!(h.worktrees.count("commitFix"), 0);
    assert_eq!(h.controller(&id).status.as_deref(), Some("Checking changes and creating a local commit…"));
    assert!(h.controller(&id).is_running());
    assert!(!h.controller(&id).can_stop());
    #[cfg(feature = "egui-ui")]
    assert!(press_discuss_stop_shortcut(&mut h));
    h.ctl(&id, |c, s| {
        c.stop(s);
        c.send(s, "not yet");
        c.fix_it(s);
        c.convert_to_comment(s);
    });
    assert_eq!(writer.interrupts.load(Ordering::SeqCst), 0);
    assert_eq!(h.sessions.count(), 2);
    assert!(h.one_shot.configs().is_empty());
    assert_eq!(h.s().fix_requests.len(), 1);

    release_tx.send(()).unwrap();
    let completion = completion_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    h.s().spawner = previous_spawner;
    h.apply(vec![completion]);
    assert_eq!(h.s().fix_status(&id).unwrap().status, FixStatus::Committed);
    assert!(!h.controller(&id).is_running());
}

#[test]
fn fix_it_commits_new_commits() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    let s = h.sessions.get(0);
    s.reply("Found it.", "sess-1");
    h.drain();
    assert!(!h.controller(&id).is_running());
    h.worktrees.set_head("base");
    h.worktrees.set_commits(vec![commit("old1", "earlier")]);
    h.act(|s| s.refresh_git_state(false));
    h.ctl(&id, |c, s| c.fix_it(s));
    assert!(s.terminated.load(Ordering::SeqCst));
    let writer = h.sessions.get(1);
    assert_eq!(writer.config.permission_mode, "dontAsk");
    assert_eq!(writer.config.resume_session_id, None);
    assert!(writer.sent()[0].contains("Found it."));
    assert!(writer.sent()[0].ends_with(prompts::FIX_INSTRUCTION));
    s.emit(SessionOutput::Exited { status: 1, stderr: "late event".into() });
    h.drain();
    assert!(h.controller(&id).is_fixing());
    assert_eq!(h.s().fix_status(&id).unwrap().status, FixStatus::Running);
    assert!(h.controller(&id).is_fixing());
    // The agent commits: HEAD moves and a new commit appears on top.
    h.worktrees.set_head("new1");
    h.worktrees.set_commits(vec![commit("new1", "fix"), commit("base", "earlier")]);
    writer.reply("Committed.", "fix-session");
    h.drain();
    let f = h.s().fix_status(&id).unwrap().clone();
    assert_eq!(f.status, FixStatus::Committed);
    assert_eq!(f.commits, ["new1"]);
    assert_eq!(h.s().discuss_threads[&id].fix_commits, ["new1"]);
    assert_eq!(h.s().local_commits.len(), 2);
    assert!(!h.controller(&id).is_fixing());
    assert!(writer.terminated.load(Ordering::SeqCst));
    assert!(h.s().discuss_threads[&id].session_id.is_none());
    send(&mut h, &id, "Explain the fix.");
    let reader = h.sessions.get(2);
    assert_eq!(reader.config.permission_mode, "plan");
    assert_eq!(reader.config.resume_session_id, None);
    assert!(reader.sent()[0].contains("Committed."));
}

#[test]
fn fix_it_without_commit_fails() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    let s = h.sessions.get(0);
    s.reply("ok", "sess-1");
    h.drain();
    assert!(!h.controller(&id).is_running());
    h.ctl(&id, |c, s| c.fix_it(s));
    h.sessions.get(1).reply("I could not fix it.", "fix-session");
    h.drain();
    let f = h.s().fix_status(&id).unwrap().clone();
    assert_eq!(f.status, FixStatus::Failed);
    assert_eq!(f.error.as_deref(), Some("Claude Code · Fix it · No local changes were produced."));
}

#[test]
fn queued_fix_from_an_old_revision_does_not_run() {
    let (mut h, id1) = setup();
    let a = h.anchor(1, 13);
    let id2 = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
    send(&mut h, &id1, "a");
    h.sessions.get(0).reply("A", "s1");
    send(&mut h, &id2, "b");
    h.sessions.get(1).reply("B", "s2");
    h.drain();
    assert!(!h.controller(&id1).is_running() && !h.controller(&id2).is_running());
    h.ctl(&id1, |c, s| c.fix_it(s));
    h.ctl(&id2, |c, s| c.fix_it(s));
    assert_eq!(h.s().fix_status(&id1).unwrap().status, FixStatus::Running);
    assert_eq!(h.s().fix_status(&id2).unwrap().status, FixStatus::Queued);
    assert_eq!(h.sessions.count(), 3); // two readers, first writer
    let checkouts = h.worktrees.count("ensureWorktree");
    h.demo.simulate_push(&"c".repeat(40), None);
    h.act(|s| s.refresh());
    assert_eq!(h.worktrees.count("ensureWorktree"), checkouts);
    assert_eq!(h.s().fix_status(&id1).unwrap().status, FixStatus::Running);
    assert_eq!(h.s().fix_status(&id2).unwrap().status, FixStatus::Queued);
    h.worktrees.set_head("x1");
    h.worktrees.set_commits(vec![commit("x1", "fix")]);
    h.sessions.get(2).reply("done", "fix1");
    h.drain();
    assert_eq!(h.sessions.count(), 3);
    assert_eq!(h.worktrees.count("commitFix"), 0);
    assert_eq!(h.s().fix_status(&id1).unwrap().status, FixStatus::Failed);
    assert_eq!(h.s().fix_status(&id2).unwrap().status, FixStatus::Failed);
}

#[test]
fn queued_fix_pins_profile_and_context_even_when_settings_change() {
    for provider in Provider::ALL {
        let mut h = language_harness(provider);
        h.load();
        let a = h.anchor(0, 13);
        let id1 = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
        let a = h.anchor(1, 13);
        let id2 = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
        send(&mut h, &id1, "first");
        h.sessions.get(0).reply("Answer 1", "s1");
        send(&mut h, &id2, "second");
        h.sessions.get(1).reply("Answer 2", "s2");
        h.drain();
        h.ctl(&id1, |c, s| c.fix_it(s));
        assert!(h.sessions.get(2).sent()[0].contains("use Russian for the explanation of the fix only"));
        h.ctl(&id2, |c, s| {
            c.profiles.insert(Action::Fix, Profile { provider, model: Some("opus".into()), effort: Some("high".into()) }.into());
            c.fix_it(s);
            c.profiles.remove(&Action::Fix);
        });
        let request = h.s().fix_status(&id2).unwrap();
        assert_eq!(request.status, FixStatus::Queued);
        assert_eq!(request.run.as_ref().unwrap().key.response_language, Some(Language::Russian));
        h.services.update_settings(|s| {
            s.ai_profile = Some(Profile { provider, model: Some("haiku".into()), effort: None }.into());
            s.ai_response_language = AiResponseLanguage::English;
        });
        h.worktrees.set_head("fix1");
        h.sessions.get(2).reply("done", "writer1");
        h.drain();
        let writer = h.sessions.get(3);
        assert_eq!(writer.config.model.as_deref(), Some("opus"));
        assert_eq!(writer.config.effort.as_deref(), Some("high"));
        assert_eq!(writer.config.resume_session_id, None);
        let sent = writer.sent();
        assert!(sent[0].contains("Answer 2"));
        assert!(sent[0].contains(prompts::FIX_INSTRUCTION));
        assert!(sent[0].contains("use Russian for the explanation of the fix only"));
        assert!(sent[0].contains("existing conventions for source, comments, documentation and commit messages"));
        assert_eq!(h.s().fix_status(&id2).unwrap().status, FixStatus::Running);
    }
}

#[test]
fn cross_provider_transcript_stays_local_until_confirmed() {
    let (mut h, id) = setup();
    send(&mut h, &id, "private question");
    h.sessions.get(0).reply("private answer", "claude-thread");
    h.drain();
    h.ctl(&id, |c, s| {
        c.profiles.insert(Action::Discuss, Profile { provider: Provider::Codex, ..Default::default() }.into());
        c.send(s, "continue");
    });
    assert_eq!(h.sessions.count(), 1);
    assert!(h.controller(&id).transfer.as_ref().unwrap().transcript.contains("private answer"));
    h.ctl(&id, |c, s| c.confirm_transfer(s, Some(true)));
    let reader = h.sessions.get(1);
    assert!(reader.config.resume_session_id.is_none());
    assert!(reader.sent()[0].contains("private answer"));
    reader.reply("new answer", "codex-thread");
    h.drain();
    let t = &h.s().discuss_threads[&id];
    assert_eq!(t.messages.iter().filter(|m| m.role == Role::Assistant).count(), 2);
    assert_eq!(t.session_run.as_ref().unwrap().key.profile.provider, Provider::Codex);
    assert_eq!(t.session_run.as_ref().unwrap().effective_model.as_deref(), Some("test"));
}

#[test]
fn changed_model_restarts_native_session_without_discarding_history() {
    let (mut h, id) = setup();
    send(&mut h, &id, "question");
    h.sessions.get(0).reply("old answer", "existing-claude");
    h.drain();
    h.ctl(&id, |c, s| {
        c.profiles.insert(Action::Discuss, Profile { model: Some("opus".into()), effort: Some("high".into()), ..Default::default() }.into());
        c.send(s, "follow-up");
    });
    let reader = h.sessions.get(1);
    assert_eq!(reader.config.resume_session_id.as_deref(), Some("existing-claude"));
    assert_eq!(reader.config.effort.as_deref(), Some("high"));
    assert!(h.controller(&id).messages().iter().any(|m| m.text == "old answer"));
}

#[test]
fn zero_findings_are_cached_and_profile_change_does_not_trigger_paid_work() {
    let settings = AppSettings { auto_pre_review_max_lines: 100_000, ..Default::default() };
    let mut h = Harness::with(Opts { settings, ..Default::default() });
    h.one_shot.set_structured(r#"{"findings":[]}"#);
    h.load();
    assert!(h.s().findings.is_empty());
    assert!(h.s().findings_run.is_some());
    assert_eq!(h.one_shot.configs().len(), 1);
    let state = h.services.store.load(&pr_ref());
    h.services.update_settings(|settings| settings.ai_profile = Some(Profile { provider: Provider::Codex, ..Default::default() }.into()));
    h.act(|s| {
        s.apply_local(state);
        s.auto_run_ai();
    });
    assert_eq!(h.one_shot.configs().len(), 1);
    assert_eq!(h.s().findings_run.as_ref().unwrap().key.profile.provider, Provider::Claude);
    h.act(|s| s.start_pre_review());
    assert_eq!(h.one_shot.configs().len(), 2);
    assert_eq!(h.s().findings_run.as_ref().unwrap().key.profile.provider, Provider::Codex);
}

#[test]
fn cancelled_or_old_base_summary_does_not_overwrite_the_last_result() {
    let mut h = Harness::new();
    h.load();
    h.ensure_worktree().unwrap();
    h.one_shot.set_structured(r#"{"summary":"original","readingOrder":[],"risks":[]}"#);
    h.act(|s| s.start_summarize());
    h.one_shot.set_structured(r#"{"summary":"late","readingOrder":[],"risks":[]}"#);
    h.s().start_summarize();
    h.s().cancel_summarize();
    h.drain();
    assert_eq!(h.s().summary_state, TaskState::Cancelled);
    h.s().start_summarize();
    h.s().detail.as_mut().unwrap().base_oid = "c".repeat(40);
    h.drain();
    assert_eq!(h.s().summary.as_ref().unwrap().summary, "original");
}

#[test]
fn failed_fix_keeps_partial_changes_and_does_not_commit_them_on_retry() {
    let (mut h, id) = setup();
    send(&mut h, &id, "question");
    h.sessions.get(0).reply("answer", "s1");
    h.drain();
    h.ctl(&id, |c, s| c.fix_it(s));
    *h.worktrees.dirty.lock().unwrap() = " M src/lib.rs\n+partial change".into();
    h.sessions.get(1).emit(SessionOutput::Exited { status: 1, stderr: "unsuccessful".into() });
    h.drain();
    assert!(h.controller(&id).fix_preview.as_ref().unwrap().contains("+partial change"));
    h.ctl(&id, |c, s| c.fix_it(s));
    assert_eq!(h.sessions.count(), 2);
    assert_eq!(h.worktrees.count("commitFix"), 0);
    assert!(h.controller(&id).fix_preview.as_ref().unwrap().contains("+partial change"));
}

#[test]
fn convert_to_comment_forks_session() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    h.sessions.get(0).reply("answer", "S42");
    h.drain();
    assert!(!h.controller(&id).is_running());
    h.one_shot.set_text(Some("```markdown\nPlease add a test.\n```"));
    h.ctl(&id, |c, s| c.convert_to_comment(s));
    let anchor = h.s().discuss_threads[&id].anchor.clone();
    let cfg = h.one_shot.last_config();
    assert_eq!(cfg.resume_session_id.as_deref(), Some("S42"));
    assert!(cfg.fork_session);
    assert_eq!(cfg.permission_mode, "plan");
    assert_eq!(h.one_shot.last_prompt(), prompts::draft_comment(&anchor));
    assert_eq!(h.controller(&id).draft_state, TaskState::Idle);
    let composer = h.s().composers.values().next().unwrap().clone();
    assert_eq!(composer.text, "Please add a test.");
    assert!(composer.origin.as_deref().unwrap().starts_with("Drafted from Discuss · Claude Code"));
    assert_eq!(composer.anchor(), Some(&anchor));
}

#[test]
fn convert_without_session_includes_transcript_and_failure() {
    let (mut h, id) = setup();
    h.one_shot.set_text(Some("Draft"));
    h.ctl(&id, |c, s| c.convert_to_comment(s));
    assert!(!h.one_shot.last_config().fork_session);
    assert_eq!(h.one_shot.last_config().resume_session_id, None);
    h.one_shot.set_error(Some("fail"));
    h.ctl(&id, |c, s| c.convert_to_comment(s));
    assert!(matches!(&h.controller(&id).draft_state, TaskState::AiFailed(err) if err.error.to_string() == "fail"));
}

#[test]
fn clean_draft_strips_markdown_fences() {
    assert_eq!(clean_draft("```markdown\nHi\n```"), "Hi");
    assert_eq!(clean_draft("```md\nHi there\n```\n"), "Hi there");
    assert_eq!(clean_draft("  plain  "), "plain");
    assert_eq!(clean_draft("```suggestion\nx\n```"), "```suggestion\nx\n```");
}

#[test]
fn missing_claude_reports_not_installed() {
    let mut h = Harness::with(Opts { claude_path: None, ..Default::default() });
    h.load();
    let a = h.anchor(0, 13);
    let id = h.act(|s| s.start_discuss(Some(a), None)).unwrap();
    send(&mut h, &id, "q");
    assert_eq!(h.controller(&id).failure.as_ref().unwrap().error, ClaudeError::NotInstalled);
}

#[test]
fn shutdown_terminates_session() {
    let (mut h, id) = setup();
    send(&mut h, &id, "q");
    h.act(|s| s.delete_discuss(&id));
    assert!(h.sessions.get(0).terminated.load(Ordering::SeqCst));
}
