//! Discuss threads, the fix queue, the AI summary and the AI pre-review.

use chrono::Utc;
use review_buddy_core::claude::prompts;
use review_buddy_core::ai::{Action, Cancellation, Failure, Profile, ProviderError, RunKey, RunRequest, RunStamp};
use review_buddy_core::persistence::CachedAiResult;
use review_buddy_core::diff::line_mapper::LineMapper;
use review_buddy_core::diff::parser::UnifiedDiffParser;
use review_buddy_core::*;

use crate::discuss::DiscussController;
use crate::pr_store::{with_pr, PRStore, TaskState};

impl PRStore {
    // MARK: Discuss

    /// Creates a Discuss thread on the selection (or anchor) and opens it in the panel.
    pub fn start_discuss(&mut self, anchor: Option<CodeAnchor>, seed: Option<String>) -> Option<String> {
        let anchor = anchor.or_else(|| self.selection.as_ref().map(|s| s.anchor()))?;
        let detail = self.detail.clone()?;
        let lines = self.lines_for(&anchor);
        let sha = if anchor.side == DiffSide::Right { detail.head_oid.clone() } else { detail.base_oid.clone() };
        let mut t = DiscussThread::new(self.pr_ref.clone(), anchor, sha, DiscussThread::hash_lines(&lines));
        if t.anchor.side == DiffSide::Left {
            t.left_head_sha = Some(detail.head_oid);
            t.old_path = self.files().iter().find(|f| f.path() == t.anchor.path && f.old_path != f.path())
                .map(|f| f.old_path.clone());
        }
        let id = t.id.clone();
        self.update_discuss_thread(t);
        self.selection = None;
        self.active_discuss_id = Some(id.clone());
        self.rebuild_layout(true);
        let c = self.controller(&id);
        if let Some(seed) = seed {
            c.input = seed;
        }
        c.wants_focus = true;
        // Warm the checkout while the user types their question.
        self.ensure_worktree_then(|_, _| {});
        Some(id)
    }

    pub fn controller(&mut self, id: &str) -> &mut DiscussController {
        if !self.controllers.contains_key(id) {
            let t = self.discuss_threads[id].clone();
            self.controllers.insert(id.to_string(), DiscussController::new(&t));
        }
        self.controllers.get_mut(id).unwrap()
    }

    /// Runs `f` with the controller for `id` and the store (the controller is taken out
    /// of the map meanwhile so both can be borrowed mutably).
    pub fn with_controller<R>(&mut self, id: &str, f: impl FnOnce(&mut DiscussController, &mut PRStore) -> R) -> Option<R> {
        if !self.discuss_threads.contains_key(id) {
            return None;
        }
        self.controller(id);
        let mut c = self.controllers.remove(id)?;
        let r = f(&mut c, self);
        // A deleted thread must not get its controller back.
        if self.discuss_threads.contains_key(id) {
            self.controllers.insert(id.to_string(), c);
        } else {
            c.shutdown();
        }
        Some(r)
    }

    pub fn delete_discuss(&mut self, id: &str) {
        if self.fix_requests.iter().any(|f| f.thread_id == id && f.status == FixStatus::Running) {
            self.banner = Some("Wait for the running fix before deleting its discussion.".into());
            return;
        }
        self.fix_requests.retain(|f| f.thread_id != id || f.status != FixStatus::Queued);
        if let Some(c) = self.controllers.remove(id) {
            c.shutdown();
        }
        self.discuss_threads.remove(id);
        if self.active_discuss_id.as_deref() == Some(id) {
            self.active_discuss_id = None;
        }
        self.persist();
        self.rebuild_layout(true);
    }

    pub fn sorted_discuss_threads(&self) -> Vec<DiscussThread> {
        let mut v: Vec<DiscussThread> = self.discuss_threads.values().cloned().collect();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        v
    }

    /// Moves Discuss anchors to the current head; marks them outdated if their lines changed.
    pub fn remap_discuss_threads(&mut self) {
        let Some(detail) = self.detail.clone() else { return };
        if self.diff.is_none() {
            return;
        }
        let candidates: Vec<DiscussThread> = self
            .discuss_threads
            .values()
            .filter(|t| t.anchor.side == DiffSide::Right && t.commit_sha != detail.head_oid && t.status == DiscussStatus::Active)
            .cloned()
            .collect();
        for t in candidates {
            // Fast path: the anchored text is still at the same lines.
            let lines = self.lines_for(&t.anchor);
            if !lines.is_empty() && DiscussThread::hash_lines(&lines) == t.anchor_text_hash {
                let mut u = t.clone();
                u.commit_sha = detail.head_oid.clone();
                self.update_discuss_thread(u);
                continue;
            }
            let (Some(wt), Some(w)) = (self.worktree(), self.services.worktrees.clone()) else { continue };
            let env = self.env();
            let head = detail.head_oid.clone();
            self.spawner.spawn(move || {
                let Ok(data) = w.diff_path(&wt.repo_dir, &t.commit_sha, &head, &t.anchor.path) else {
                    return crate::rt::job(|_| {});
                };
                let parsed = UnifiedDiffParser::parse_bytes(data);
                let fd = parsed.files.first();
                let mut u = t.clone();
                match LineMapper::new(fd).map_range(t.anchor.start_line..=t.anchor.end_line) {
                    Some(r) => {
                        u.anchor = CodeAnchor::new(t.anchor.path.clone(), DiffSide::Right, *r.start(), *r.end());
                        u.commit_sha = head.clone();
                    }
                    None => u.status = DiscussStatus::Outdated,
                }
                with_pr(&env.pr_ref, move |s| {
                    let Some(mut current) = s.discuss_threads.get(&u.id).cloned() else { return };
                    if current.commit_sha != t.commit_sha || current.anchor != t.anchor || current.status != t.status
                        || s.detail.as_ref().is_none_or(|d| d.head_oid != head)
                    {
                        return;
                    }
                    current.anchor = u.anchor;
                    current.commit_sha = u.commit_sha;
                    current.status = u.status;
                    s.update_discuss_thread(current);
                    s.rebuild_layout(true);
                })
            });
        }
        self.rebuild_layout(true);
    }

    // MARK: Fix queue (one fix at a time per PR, since threads share the worktree)

    pub fn is_fix_running(&self, except: &str) -> bool {
        self.fix_requests.iter().any(|f| f.status == FixStatus::Running && f.thread_id != except)
    }

    pub fn enqueue_fix(&mut self, thread_id: &str, anchor: CodeAnchor, run: RunKey, transcript: String, start: bool) -> String {
        let mut r = FixRequest::new(thread_id, anchor, prompts::FIX_INSTRUCTION);
        r.run = Some(RunStamp::requested(run));
        r.transcript = Some(transcript);
        if start {
            r.status = FixStatus::Running;
        }
        let id = r.id.clone();
        self.fix_requests.push(r);
        self.persist();
        id
    }

    pub fn mark_fix(&mut self, id: &str, status: FixStatus, commits: Vec<String>, error: Option<String>) {
        let Some(f) = self.fix_requests.iter_mut().find(|f| f.id == id) else { return };
        f.status = status;
        if !commits.is_empty() {
            f.commits = commits;
        }
        f.error = error;
        self.persist();
    }

    pub fn run_next_queued_fix(&mut self) {
        if self.checkout_updating || self.push_state.is_running()
            || self.fix_requests.iter().any(|f| f.status == FixStatus::Running) {
            return;
        }
        let Some(next) = self.fix_requests.iter().find(|f| f.status == FixStatus::Queued).cloned() else { return };
        self.with_controller(&next.thread_id, |c, s| {
            if !c.is_running() {
                c.run_fix(s, &next.id);
            }
        });
    }

    pub fn fix_status(&self, thread_id: &str) -> Option<&FixRequest> {
        self.fix_requests.iter().rev().find(|f| f.thread_id == thread_id)
    }

    // MARK: Summary & pre-review

    pub fn ai_profile(&self, action: Action) -> Profile {
        self.services.settings().profile(action, self.ai_overrides.get(&action))
    }

    pub fn auto_run_ai(&mut self) {
        let settings = self.services.settings();
        let Some(detail) = self.detail.as_ref() else { return };
        let within_limit = settings.auto_pre_review_max_lines > 0
            && detail.additions.saturating_add(detail.deletions) <= settings.auto_pre_review_max_lines;
        for (action, enabled) in [(Action::Summary, settings.auto_summarize), (Action::PreReview, within_limit)] {
            if !enabled || self.ai_cancellations.contains_key(&action) {
                continue;
            }
            let Some(detail) = self.detail.as_ref() else { return };
            let current = match action {
                Action::Summary => self.summary.as_ref().and_then(|r| r.run.as_ref()),
                _ => self.findings_run.as_ref(),
            };
            // Changing settings is not a request to pay for a second result on the same revision.
            if current.is_some_and(|r| r.key.matches_revision(detail)) {
                continue;
            }
            let run = RunKey::new(detail, action, settings.profile(action, None))
                .with_response_language(settings.resolved_ai_language());
            let exact = self.ai_cache.iter().find(|r| r.run().is_some_and(|r| r.key == run));
            let previous = self.ai_cache.iter().rev().find(|r| r.run().is_some_and(|r|
                r.key.action == action && r.key.matches_revision(detail)));
            if let Some(result) = exact.or(previous).cloned() {
                self.show_ai_result(result);
            } else {
                let attempt = (action, run.base_oid.clone(), run.head_oid.clone());
                if self.auto_ai_attempted.insert(attempt) {
                    self.start_ai(run);
                }
            }
        }
    }

    pub fn set_summary(&mut self, s: Option<AISummary>, state: TaskState) {
        let order = |x: &Option<AISummary>| x.as_ref().map(|s| s.reading_order.clone());
        let changed = order(&s) != order(&self.summary);
        self.summary = s;
        self.summary_state = state;
        // A new reading order moves its files to the top (unless the user set their own).
        if changed && self.custom_review_order.is_none() {
            self.apply_file_order();
        }
    }

    pub fn start_summarize(&mut self) {
        self.start_manual_ai(Action::Summary);
    }

    pub fn start_pre_review(&mut self) {
        self.start_manual_ai(Action::PreReview);
    }

    fn start_manual_ai(&mut self, action: Action) {
        let Some(detail) = self.detail.as_ref() else { return };
        let settings = self.services.settings();
        let profile = settings.profile(action, self.ai_overrides.get(&action));
        let run = RunKey::new(detail, action, profile).with_response_language(settings.resolved_ai_language());
        self.start_ai(run);
    }

    fn set_ai_state(&mut self, action: Action, state: TaskState) {
        match action {
            Action::Summary => self.summary_state = state,
            Action::PreReview => self.pre_review_state = state,
            _ => unreachable!(),
        }
    }

    fn start_ai(&mut self, run: RunKey) {
        let action = run.action;
        if self.ai_cancellations.contains_key(&action) {
            return;
        }
        let Some(detail) = self.detail.clone() else { return };
        self.auto_ai_attempted.insert((action, run.base_oid.clone(), run.head_oid.clone()));
        let profile = run.profile.clone();
        let fail = move |stage, error| TaskState::AiFailed(Failure::new(action, profile.clone(), stage, error));
        let adapter = match self.services.adapter(run.profile.provider) {
            Ok(adapter) => adapter,
            Err(e) => {
                self.set_ai_state(action, fail("prepare", e));
                return;
            }
        };
        let cancel = Cancellation::default();
        self.ai_cancellations.insert(action, cancel.clone());
        self.set_ai_state(action, TaskState::Running("Preparing checkout…".into()));
        self.ensure_worktree_then(move |s, wt| {
            let wt = match wt {
                Ok(w) if !cancel.is_cancelled() => w,
                result => {
                    s.ai_cancellations.remove(&action);
                    let state = if cancel.is_cancelled() { TaskState::Cancelled }
                        else { fail("checkout", ProviderError::Failed(result.unwrap_err())) };
                    s.set_ai_state(action, state);
                    return;
                }
            };
            s.set_ai_state(action, TaskState::Running(format!("{} is reading the diff…", run.profile.provider.label())));
            let env = s.env();
            let services = s.services.clone();
            s.spawner.spawn(move || {
                let result = (|| {
                    services.check_action(run.profile.provider, action).map_err(|e| fail("capabilities", e))?;
                    services.validate_selection(&run.profile, &wt.path).map_err(|e| fail("selection", e))?;
                    let git = env.worktrees.as_ref().unwrap();
                    // A reused worktree might predate this PR revision. Fetch only if the pinned objects are missing.
                    let diff = git.diff(&wt.repo_dir, &run.base_oid, &run.head_oid)
                        .or_else(|_| {
                            git.fetch_pr(&wt.repo_dir, &detail)?;
                            git.diff(&wt.repo_dir, &run.base_oid, &run.head_oid)
                        }).map_err(|_| fail("pinned diff", ProviderError::Failed(
                            "Could not read the pinned PR revision.".into())))?;
                    if cancel.is_cancelled() {
                        return Err(TaskState::Cancelled);
                    }
                    let (schema, mut prompt) = match action {
                        Action::Summary => (prompts::SUMMARY_SCHEMA, prompts::summary(&detail)),
                        _ => (prompts::PRE_REVIEW_SCHEMA, prompts::pre_review(&detail)),
                    };
                    prompts::append_response_language(&mut prompt, &run);
                    prompt.push_str(&format!("\n\nThe exact published diff at {}...{} follows. Use this diff for all paths and line numbers.\n<pr_diff>\n", run.base_oid, run.head_oid));
                    prompt.push_str(&String::from_utf8_lossy(&diff));
                    prompt.push_str("\n</pr_diff>");
                    let request = RunRequest {
                        action, profile: run.profile.clone(), cwd: wt.path, resume_session_id: None, fork_session: false,
                        system_prompt: Some(prompts::system_prompt(&detail)), json_schema: Some(schema.into()),
                    };
                    let result = adapter.run(request, &prompt, &cancel).map_err(|e| if e == ProviderError::Cancelled {
                        TaskState::Cancelled
                    } else { fail("provider", e) })?;
                    let parsed = UnifiedDiffParser::parse_bytes(diff);
                    let mut stamp = RunStamp::requested(run.clone());
                    stamp.confirm(&result);
                    let bad_output = |e| fail("validate response", e);
                    let value = result.decode_output::<serde_json::Value>().map_err(bad_output)?;
                    let now = Some(Utc::now());
                    match action {
                        Action::Summary => {
                            if !value["summary"].is_string() || !value["readingOrder"].is_array() || !value["risks"].is_array() {
                                return Err(bad_output(ProviderError::BadOutput));
                            }
                            let mut result: AISummary = serde_json::from_value(value).map_err(|_| bad_output(ProviderError::BadOutput))?;
                            if result.summary.trim().is_empty() {
                                return Err(bad_output(ProviderError::BadOutput));
                            }
                            result.reading_order.retain(|i| parsed.file_index(&i.path).is_some());
                            result.risks.retain(|i| i.path.as_ref().is_none_or(|p| parsed.file_index(p).is_some()));
                            result.head_sha = Some(run.head_oid.clone());
                            result.created_at = now;
                            result.run = Some(stamp);
                            Ok(CachedAiResult::Summary(result))
                        }
                        _ => {
                            let raw = value["findings"].as_array().ok_or_else(|| bad_output(ProviderError::BadOutput))?;
                            let mut findings: Vec<AIFinding> = vec![];
                            for v in raw {
                                let (Some(start), Some(end)) = (v["startLine"].as_i64(), v["endLine"].as_i64()) else {
                                    return Err(bad_output(ProviderError::BadOutput));
                                };
                                if v["side"].as_str().and_then(DiffSide::parse).is_none()
                                    || !matches!(v["severity"].as_str(), Some("high" | "medium" | "low" | "nit"))
                                    || !v["body"].is_string()
                                    || !(v["suggestion"].is_string() || v["suggestion"].is_null())
                                {
                                    return Err(bad_output(ProviderError::BadOutput));
                                }
                                let mut f: AIFinding = serde_json::from_value(v.clone()).map_err(|_| bad_output(ProviderError::BadOutput))?;
                                if start >= 1 && end >= start && valid_finding(&parsed, &f) {
                                    f.id = new_id();
                                    f.state = FindingState::Open;
                                    findings.push(f);
                                }
                            }
                            Ok(CachedAiResult::PreReview(PreReviewResult {
                                findings, head_sha: Some(run.head_oid.clone()), run: Some(stamp), created_at: now,
                            }))
                        }
                    }
                })();
                with_pr(&env.pr_ref, move |s| {
                    s.ai_cancellations.remove(&action);
                    if cancel.is_cancelled() {
                        s.set_ai_state(action, TaskState::Cancelled);
                        return;
                    }
                    if !s.detail.as_ref().is_some_and(|d| run.matches_revision(d)) {
                        s.set_ai_state(action, TaskState::Idle);
                        s.auto_run_ai();
                        return;
                    }
                    match result {
                        Ok(result) => {
                            s.ai_cache.retain(|r| !r.run().is_some_and(|r| r.key == run));
                            s.ai_cache.push(result.clone());
                            s.show_ai_result(result);
                        }
                        Err(state) => s.set_ai_state(action, state),
                    }
                })
            });
        });
    }

    fn show_ai_result(&mut self, result: CachedAiResult) {
        match result {
            CachedAiResult::Summary(summary) => self.set_summary(Some(summary), TaskState::Idle),
            CachedAiResult::PreReview(mut pre_review) => {
                if self.findings_run.as_ref().zip(pre_review.run.as_ref()).is_some_and(|(a, b)|
                    a.key.head_oid == b.key.head_oid && a.key.base_oid == b.key.base_oid)
                {
                    pre_review.findings.extend(self.findings.values().filter(|f| f.state != FindingState::Open).cloned());
                }
                self.findings = pre_review.findings.into_iter().map(|f| (f.id.clone(), f)).collect();
                self.findings_head_sha = pre_review.head_sha;
                self.findings_run = pre_review.run;
                self.findings_created_at = pre_review.created_at;
                self.pre_review_state = TaskState::Idle;
                self.rebuild_layout(true);
            }
        }
        self.persist();
    }

    #[cfg(test)]
    pub fn apply_pre_review(&mut self, findings: Vec<AIFinding>) {
        let detail = self.detail.as_ref().unwrap();
        self.show_ai_result(CachedAiResult::PreReview(PreReviewResult {
            findings, head_sha: Some(detail.head_oid.clone()),
            run: Some(RunStamp::requested(RunKey::new(detail, Action::PreReview, Profile::default()))),
            created_at: Some(Utc::now()),
        }));
    }

    pub fn cancel_summarize(&mut self) {
        self.cancel_ai(Action::Summary);
    }

    pub fn cancel_pre_review(&mut self) {
        self.cancel_ai(Action::PreReview);
    }

    fn cancel_ai(&mut self, action: Action) {
        if let Some(cancel) = self.ai_cancellations.get(&action) {
            cancel.cancel();
            self.set_ai_state(action, TaskState::Running("Cancelling…".into()));
        }
    }

    pub fn open_findings(&self) -> Vec<AIFinding> {
        let mut v: Vec<AIFinding> = self.findings.values().filter(|f| f.state == FindingState::Open).cloned().collect();
        v.sort_by(|a, b| (a.severity, &a.path, a.start_line).cmp(&(b.severity, &b.path, b.start_line)));
        v
    }

    fn set_finding_state(&mut self, id: &str, state: FindingState) -> Option<AIFinding> {
        let f = self.findings.get_mut(id)?;
        f.state = state;
        let f = f.clone();
        if let Some(run) = &self.findings_run {
            for entry in &mut self.ai_cache {
                if let CachedAiResult::PreReview(cached) = entry {
                    if cached.run.as_ref().is_some_and(|stamp| stamp.key == run.key) {
                        if let Some(f) = cached.findings.iter_mut().find(|f| f.id == id) {
                            f.state = state;
                        }
                    }
                }
            }
        }
        self.persist();
        Some(f)
    }

    pub fn accept_finding(&mut self, id: &str) {
        if self.findings_are_outdated() { return; }
        if let Some(f) = self.set_finding_state(id, FindingState::Accepted) {
            let revision = self.findings_run.as_ref().map(|run| ReviewRevision {
                base_oid: run.key.base_oid.clone(), head_oid: run.key.head_oid.clone(),
            });
            self.start_comment_at(Some(f.anchor()), &f.comment_body(), Some("From AI pre-review"), revision);
            self.rebuild_layout(true);
        }
    }

    pub fn dismiss_finding(&mut self, id: &str) {
        if self.set_finding_state(id, FindingState::Dismissed).is_some() {
            self.rebuild_layout(true);
        }
    }

    pub fn discuss_finding(&mut self, id: &str) {
        if self.findings_are_outdated() { return; }
        if let Some(f) = self.set_finding_state(id, FindingState::Discussed) {
            let seed = format!("The AI pre-review flagged this: **{}** — {}\n\nIs this a real problem? ", f.title, f.body);
            self.start_discuss(Some(f.anchor()), Some(seed));
        }
    }
}


fn valid_finding(diff: &DiffSet, finding: &AIFinding) -> bool {
    let Some(file) = diff.file_index(&finding.path).map(|i| &diff.files[i]) else { return false };
    let (a, b) = (finding.start_line, finding.end_line);
    file.hunks.iter().any(|hunk| {
        let (start, count) = match finding.side {
            DiffSide::Left => (hunk.old_start, hunk.old_count),
            DiffSide::Right => (hunk.new_start, hunk.new_count),
        };
        let (start, count) = (i64::from(start), i64::from(count));
        a >= start && b < start + count
    })
}
