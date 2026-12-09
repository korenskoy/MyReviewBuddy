//! One persisted local transcript and a replaceable provider session.

use review_buddy_core::ai::{
    Action, Cancellation, Event, Failure, OutputSink, Profile, ProfileChoice, Provider, ProviderError, RunKey, RunRequest, RunStamp, Session,
    SessionOutput,
};
use review_buddy_core::claude::prompts;
use review_buddy_core::ai::transcript::{DiscussMessage, Role, TranscriptReducer};
use review_buddy_core::git::worktree::Worktree;
use review_buddy_core::*;

use crate::pr_store::{split_lines, with_pr, PRStore, TaskState};

pub struct PendingTransfer {
    pub run: RunKey,
    pub transcript: String,
    question: String,
}

struct Turn {
    stamp: RunStamp,
    first_message: usize,
    question: String,
    stopping: bool,
}

pub struct DiscussController {
    pub thread_id: String,
    pub reducer: TranscriptReducer,
    pub status: Option<String>,
    pub draft_state: TaskState,
    pub draft_run: Option<RunStamp>,
    pub failure: Option<Failure>,
    pub fix_preview: Option<String>,
    pub input: String,
    pub wants_focus: bool,
    pub profiles: std::collections::HashMap<Action, ProfileChoice>,
    pub transfer: Option<PendingTransfer>,
    session: Option<(String, RunKey, Box<dyn Session>)>,
    turn: Option<Turn>,
    draft_cancel: Option<Cancellation>,
    /// Request ID, followed by HEAD from the clean start once checkout is ready.
    fix_baseline: Option<(String, Option<String>)>,
}

impl DiscussController {
    pub fn new(thread: &DiscussThread) -> Self {
        Self {
            thread_id: thread.id.clone(),
            reducer: TranscriptReducer::new(thread.messages.clone(), thread.session_id.clone()),
            status: None,
            draft_state: TaskState::Idle,
            draft_run: None,
            failure: None,
            fix_preview: None,
            input: String::new(),
            wants_focus: false,
            profiles: Default::default(),
            transfer: None,
            session: None,
            turn: None,
            draft_cancel: None,
            fix_baseline: None,
        }
    }

    pub fn messages(&self) -> &[DiscussMessage] {
        self.reducer.messages()
    }

    pub fn is_running(&self) -> bool {
        self.turn.is_some() || self.status.is_some() || self.is_fixing()
    }

    pub fn can_stop(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| !turn.stopping)
    }

    pub fn is_fixing(&self) -> bool {
        self.fix_baseline.is_some()
    }

    pub fn profile(&self, pr: &PRStore, action: Action) -> Profile {
        pr.services.settings().profile(action, self.profiles.get(&action))
    }

    pub fn send(&mut self, pr: &mut PRStore, raw: &str) {
        if !raw.trim().is_empty() {
            self.prepare(pr, Action::Discuss, raw.trim().into());
        }
    }

    pub fn fix_it(&mut self, pr: &mut PRStore) {
        if !pr.fix_status(&self.thread_id).is_some_and(|r| matches!(r.status, FixStatus::Queued | FixStatus::Running)) {
            self.prepare(pr, Action::Fix, prompts::FIX_INSTRUCTION.into());
        }
    }

    pub fn convert_to_comment(&mut self, pr: &mut PRStore) {
        if let Some(thread) = pr.discuss_threads.get(&self.thread_id) {
            self.prepare(pr, Action::DraftComment, prompts::draft_comment(&thread.anchor));
        }
    }

    fn prepare(&mut self, pr: &mut PRStore, action: Action, question: String) {
        if self.is_running() || self.draft_state.is_running() || self.transfer.is_some() {
            return;
        }
        let (Some(thread), Some(detail)) = (pr.discuss_threads.get(&self.thread_id), pr.detail.as_ref()) else { return };
        let settings = pr.services.settings();
        let profile = settings.profile(action, self.profiles.get(&action));
        let run = RunKey::new(detail, action, profile).with_response_language(settings.resolved_ai_language());
        if let Err(e) = pr.services.adapter(run.profile.provider) {
            self.failure = Some(Failure::new(action, run.profile, "prepare", e));
            if action == Action::Discuss {
                self.input = question;
            }
            return;
        }
        let resume = resume_id(thread, &run).is_some();
        let mut transcript = String::new();
        let mut crosses_provider = false;
        if !resume {
            for message in self.messages() {
                let role = match message.role {
                    Role::User => "Reviewer",
                    Role::Assistant => "Assistant",
                    _ => continue,
                };
                if message.run.as_ref().map_or(Provider::Claude, |s| s.key.profile.provider) != run.profile.provider {
                    crosses_provider = true;
                }
                transcript.push_str(&format!("{role}: {}\n", message.text));
            }
        }
        let pending = PendingTransfer { run, question, transcript };
        if crosses_provider {
            self.transfer = Some(pending);
        } else {
            self.launch(pr, pending);
        }
    }

    pub fn confirm_transfer(&mut self, pr: &mut PRStore, include: Option<bool>) {
        let Some(mut pending) = self.transfer.take() else { return };
        match include {
            Some(true) => self.launch(pr, pending),
            Some(false) if pending.run.action == Action::Discuss => {
                pending.transcript.clear();
                self.launch(pr, pending);
            }
            _ if pending.run.action == Action::Discuss => self.input = pending.question,
            _ => {}
        }
    }

    fn launch(&mut self, pr: &mut PRStore, pending: PendingTransfer) {
        let PendingTransfer { run, question, transcript } = pending;
        let (Some(thread), Some(detail)) = (pr.discuss_threads.get(&self.thread_id).cloned(), pr.detail.clone()) else { return };
        if !run.matches_revision(&detail) {
            self.failure = Some(Failure::new(run.action, run.profile, "revision", revision_changed()));
            if run.action == Action::Discuss {
                self.input = question;
            }
            return;
        }
        self.failure = None;
        match run.action {
            Action::Fix => {
                let start = !pr.is_fix_running(&self.thread_id) && !pr.checkout_updating && !pr.push_state.is_running();
                let id = pr.enqueue_fix(&self.thread_id, thread.anchor, run, transcript, start);
                if start {
                    self.run_fix(pr, &id);
                }
            }
            Action::Discuss => self.send_turn(pr, thread, detail, run, question, transcript),
            Action::DraftComment => self.draft(pr, thread, detail, run, question, transcript),
            _ => unreachable!(),
        }
    }

    pub fn run_fix(&mut self, pr: &mut PRStore, request_id: &str) {
        let Some(request) = pr.fix_requests.iter().find(|r| r.id == request_id).cloned() else { return };
        let (Some(thread), Some(detail), Some(run)) = (pr.discuss_threads.get(&self.thread_id).cloned(), pr.detail.clone(), request.run)
        else {
            pr.mark_fix(request_id, FixStatus::Failed, vec![], Some("This queued fix has no pinned revision or profile.".into()));
            return;
        };
        if !run.key.matches_revision(&detail) || thread.anchor != request.anchor || !anchor_matches(&thread, &detail) {
            pr.mark_fix(request_id, FixStatus::Failed, vec![], Some(revision_changed().to_string()));
            pr.run_next_queued_fix();
            return;
        }
        pr.mark_fix(request_id, FixStatus::Running, vec![], None);
        self.fix_baseline = Some((request_id.into(), None));
        self.fix_preview = None;
        self.send_turn(pr, thread, detail, run.key, request.instructions, request.transcript.unwrap_or_default());
    }

    fn send_turn(&mut self, pr: &mut PRStore, thread: DiscussThread, detail: PRDetail, run: RunKey, question: String, transcript: String) {
        let resume = resume_id(&thread, &run);
        let fixing = run.action == Action::Fix;
        let first = resume.is_none();
        let prompt_text = if first { with_transcript(&transcript, &question) } else { format!("Question:\n{question}") };
        let first_message = self.messages().len();
        self.reducer.user_sent(&question, None);
        self.turn = Some(Turn { stamp: RunStamp::requested(run.clone()), first_message, question, stopping: false });
        self.save(pr);
        self.status = Some("Preparing checkout…".into());
        let (on_file, others): (Vec<_>, Vec<_>) = pr.threads.values().cloned().partition(|t| t.path == thread.anchor.path);
        let tid = self.thread_id.clone();
        pr.ensure_worktree_then(move |s, wt| {
            let env = s.env();
            let services = s.services.clone();
            s.spawner.spawn(move || {
                let mut preview = None;
                let prep = (|| {
                    let wt = wt.map_err(ProviderError::Failed)?;
                    services.check_action(run.profile.provider, run.action)?;
                    services.validate_selection(&run.profile, &wt.path)?;
                    let mut before = None;
                    if fixing {
                        let git = env.worktrees.as_ref().unwrap();
                        let dirty = git.pending_fix_changes(&wt).map_err(ProviderError::Failed)?;
                        if !dirty.is_empty() {
                            preview = Some(dirty);
                            return Err(ProviderError::Unsupported(
                                "Review or discard the existing local changes before retrying Fix it.".into(),
                            ));
                        }
                        if !git.checkout_contains(&wt, &run.head_oid).map_err(ProviderError::Failed)? {
                            return Err(revision_changed());
                        }
                        before = Some(git.head_sha(&wt).map_err(ProviderError::Failed)?);
                    }
                    let mut prompt = if first {
                        let (anchor, sha, selected, surrounding) = anchored_context(&env, &wt, &thread).map_err(ProviderError::Failed)?;
                        let context = before.as_ref().and_then(|head| {
                            let git = env.worktrees.as_ref()?;
                            let data = git.file_contents(&wt.repo_dir, head, &thread.anchor.path).ok()?;
                            if data.len() > 64 * 1024 {
                                return None;
                            }
                            let text = String::from_utf8(data).ok()?;
                            Some(format!("<local_file path={:?}>\n{text}\n</local_file>\n\n", thread.anchor.path))
                        });
                        let text = context.map_or_else(|| prompt_text.clone(), |current| format!("{current}{prompt_text}"));
                        prompts::discuss_context(&detail, &anchor, &sha, &selected, Some(&surrounding), &on_file, &others, &text)
                    } else {
                        prompt_text
                    };
                    prompts::append_response_language(&mut prompt, &run);
                    Ok((wt, before, prompt))
                })();
                with_pr(&env.pr_ref, move |s| {
                    s.with_controller(&tid, |c, s| {
                        c.status = None;
                        if c.turn.as_ref().is_some_and(|t| t.stopping) {
                            c.complete_turn(s, Err(ProviderError::Cancelled));
                            return;
                        }
                        let r = prep.and_then(|(wt, before, prompt)| {
                            if !s.detail.as_ref().is_some_and(|d| run.matches_revision(d)) {
                                return Err(revision_changed());
                            }
                            if let Some((_, baseline)) = c.fix_baseline.as_mut() {
                                *baseline = before;
                            }
                            c.start_session(s, &wt, &detail, run, resume)?;
                            let (_, _, sess) = c.session.as_ref().unwrap();
                            sess.set_turn_active(true);
                            sess.send(&prompt)
                        });
                        if let Err(e) = r {
                            c.fix_preview = preview;
                            c.complete_turn(s, Err(e));
                        }
                    });
                    s.run_next_queued_fix();
                })
            });
        });
    }

    pub fn stop(&mut self, pr: &mut PRStore) {
        if !self.can_stop() {
            return;
        }
        self.turn.as_mut().unwrap().stopping = true;
        if self.status.is_none() {
            if let Some((_, _, session)) = &self.session {
                session.interrupt();
            }
        }
        self.reducer.interrupted();
        self.status = Some("Cancelling…".into());
        self.save(pr);
    }

    fn draft(&mut self, pr: &mut PRStore, thread: DiscussThread, detail: PRDetail, run: RunKey, question: String, transcript: String) {
        let resume_session_id = resume_id(&thread, &run);
        let revision = anchor_matches(&thread, &detail).then(|| detail.revision());
        let cancel = Cancellation::default();
        self.draft_cancel = Some(cancel.clone());
        self.draft_state = TaskState::Running("Drafting comment…".into());
        let tid = self.thread_id.clone();
        pr.ensure_worktree_then(move |s, wt| {
            let services = s.services.clone();
            let env = s.env();
            s.spawner.spawn(move || {
                let result = (|| {
                    if cancel.is_cancelled() {
                        return Err(ProviderError::Cancelled);
                    }
                    let wt = wt.map_err(ProviderError::Failed)?;
                    services.check_action(run.profile.provider, run.action)?;
                    services.validate_selection(&run.profile, &wt.path)?;
                    let adapter = services.adapter(run.profile.provider)?;
                    let request = RunRequest {
                        action: run.action,
                        profile: run.profile.clone(),
                        cwd: wt.path,
                        fork_session: resume_session_id.is_some(),
                        resume_session_id,
                        system_prompt: Some(prompts::system_prompt(&detail)),
                        json_schema: None,
                    };
                    let mut prompt = with_transcript(&transcript, &question);
                    prompts::append_response_language(&mut prompt, &run);
                    let result = adapter.run(request, &prompt, &cancel)?;
                    let body = clean_draft(result.text.as_deref().unwrap_or(""));
                    if body.is_empty() {
                        return Err(ProviderError::BadOutput);
                    }
                    let mut stamp = RunStamp::requested(run.clone());
                    stamp.confirm(&result);
                    Ok((body, stamp))
                })();
                with_pr(&env.pr_ref, move |s| {
                    s.with_controller(&tid, |c, s| {
                        c.draft_cancel = None;
                        if cancel.is_cancelled() {
                            c.draft_state = TaskState::Cancelled;
                            return;
                        }
                        match result {
                            Ok((body, stamp)) => {
                                let label = stamp.label();
                                c.draft_run = Some(stamp);
                                c.draft_state = TaskState::Idle;
                                if revision.is_some() && revision == s.detail.as_ref().map(PRDetail::revision) {
                                    s.scroll_to_anchor(&thread.anchor);
                                } else {
                                    s.banner = Some(
                                        "The draft belongs to an older or unknown PR revision. Its text is available in Review.".into(),
                                    );
                                }
                                s.start_comment_at(
                                    Some(thread.anchor.clone()),
                                    &body,
                                    Some(&format!("Drafted from Discuss · {label}")),
                                    revision,
                                );
                            }
                            Err(e) => c.draft_state = TaskState::AiFailed(Failure::new(run.action, run.profile, "draft", e)),
                        }
                    });
                })
            });
        });
    }

    pub fn cancel_draft(&mut self) {
        if let Some(cancel) = &self.draft_cancel {
            cancel.cancel();
            self.draft_state = TaskState::Running("Cancelling…".into());
        }
    }

    fn start_session(
        &mut self,
        pr: &PRStore,
        wt: &Worktree,
        detail: &PRDetail,
        run: RunKey,
        resume: Option<String>,
    ) -> Result<(), ProviderError> {
        // The language belongs to the turn, not to the provider session.
        let run = run.with_response_language(None);
        if self.session.as_ref().is_some_and(|(_, key, _)| *key == run) {
            return Ok(());
        }
        self.reset_session();
        self.reducer.clear_session_id();
        let adapter = pr.services.adapter(run.profile.provider)?;
        let request = RunRequest {
            action: run.action,
            profile: run.profile.clone(),
            cwd: wt.path.clone(),
            resume_session_id: resume,
            fork_session: false,
            system_prompt: Some(prompts::system_prompt(detail)),
            json_schema: None,
        };
        let spawner = pr.spawner.clone();
        let r = pr.pr_ref.clone();
        let tid = self.thread_id.clone();
        let token = new_id();
        let token_for_sink = token.clone();
        let sink: OutputSink = Box::new(move |out| {
            let tid = tid.clone();
            let token = token_for_sink.clone();
            spawner.post(with_pr(&r, move |s| s.handle_session_output(&tid, &token, out)));
        });
        self.session = Some((token, run, adapter.session(request, sink)?));
        Ok(())
    }

    pub fn handle(&mut self, pr: &mut PRStore, token: &str, out: SessionOutput) {
        if !self.session.as_ref().is_some_and(|(active, _, _)| active == token) {
            return;
        }
        let Some(turn) = &mut self.turn else {
            if matches!(out, SessionOutput::Exited { .. }) {
                self.session = None;
            }
            return;
        };
        match out {
            SessionOutput::Event(Event::Result(result)) => {
                if let Some((_, _, s)) = &self.session {
                    s.set_turn_active(false);
                }
                turn.stamp.confirm(&result);
                if turn.stopping || result.subtype == "cancelled" {
                    self.complete_turn(pr, Err(ProviderError::Cancelled));
                } else if result.is_error {
                    self.complete_turn(pr, Err(ProviderError::Failed(result.text.unwrap_or(result.subtype))));
                } else {
                    if let Some(text) = &result.text {
                        if !text.is_empty() && !self.reducer.messages()[turn.first_message..].iter().any(|m| m.role == Role::Assistant) {
                            self.reducer.apply(&Event::Assistant {
                                message_id: new_id(),
                                blocks: vec![review_buddy_core::ai::ContentBlock::Text(text.clone())],
                            });
                        }
                    }
                    self.reducer.apply(&Event::Result(result));
                    self.complete_turn(pr, Ok(()));
                }
            }
            SessionOutput::Event(event) if !turn.stopping => {
                if let Event::Initialized { model, .. } = &event {
                    turn.stamp.effective_model = model.clone();
                }
                self.reducer.apply(&event);
                if matches!(event, Event::Assistant { .. } | Event::Initialized { .. }) {
                    self.save(pr);
                }
            }
            SessionOutput::Event(_) => {}
            SessionOutput::Exited { status, stderr } => {
                let e = if turn.stopping {
                    ProviderError::Cancelled
                } else {
                    let cause = if stderr.trim().is_empty() { "The provider exited before finishing the turn." } else { stderr.trim() };
                    ProviderError::Failed(format!("{cause} Exit code {status}."))
                };
                self.session = None;
                self.complete_turn(pr, Err(e));
            }
        }
    }

    fn complete_turn(&mut self, pr: &mut PRStore, result: Result<(), ProviderError>) {
        let Some(turn) = self.turn.take() else { return };
        let fixing = self.is_fixing();
        self.status = None;
        if let Err(error) = &result {
            if !matches!(error, ProviderError::Cancelled) {
                let failure = Failure::new(turn.stamp.key.action, turn.stamp.key.profile.clone(), "turn", error.clone());
                self.reducer.process_exited(-1, &failure.message());
                self.failure = Some(failure);
                if !fixing && self.input.is_empty() {
                    self.input = turn.question.clone();
                }
            }
            self.reset_session();
        }
        self.reducer.stamp_turn(turn.first_message, &turn.stamp);
        if let Some(mut thread) = pr.discuss_threads.get(&self.thread_id).cloned() {
            thread.messages = self.messages().to_vec();
            if !fixing && result.is_ok() {
                thread.session_id = self.reducer.session_id().map(str::to_string);
                thread.session_run = Some(turn.stamp.clone());
            } else if self.fix_baseline.as_ref().is_some_and(|(_, before)| before.is_some()) {
                // The next Discuss session needs the fix transcript, which was not sent to its old session.
                thread.session_id = None;
            }
            pr.update_discuss_thread(thread);
        }
        if fixing {
            self.reset_session();
            self.finish_fix(pr, &turn.stamp, result);
        } else {
            pr.run_next_queued_fix();
        }
    }

    fn finish_fix(&mut self, pr: &mut PRStore, stamp: &RunStamp, result: Result<(), ProviderError>) {
        let Some((request_id, before)) = self.fix_baseline.take() else { return };
        let tid = self.thread_id.clone();
        let wt = pr.worktree();
        let env = pr.env();
        let result = result.and_then(|()| {
            if pr.detail.as_ref().is_some_and(|d| stamp.key.matches_revision(d)) {
                Ok(())
            } else {
                Err(revision_changed())
            }
        });
        // The provider has stopped. Keep the queue locked until the app finishes its Git work.
        self.status = Some(if result.is_ok() && before.is_some() && wt.is_some() {
            "Checking changes and creating a local commit…"
        } else {
            "Checking local changes…"
        }.into());
        let stamp = stamp.clone();
        pr.spawner.spawn(move || {
            let mut preview = None;
            let result = (|| {
                let out = result.and_then(|()| {
                    let (Some(git), Some(wt), Some(before)) = (&env.worktrees, &wt, &before) else {
                        return Err(ProviderError::Failed("The Fix it checkout is no longer available.".into()));
                    };
                    git.commit_fix(wt, before)
                        .map_err(ProviderError::Failed)?
                        .ok_or_else(|| ProviderError::Failed("No local changes were produced.".into()))
                });
                if out.is_err() && before.is_some() {
                    if let (Some(git), Some(wt)) = (&env.worktrees, &wt) {
                        preview = git.pending_fix_changes(wt).ok().filter(|diff| !diff.is_empty());
                    }
                }
                out
            })();
            with_pr(&env.pr_ref, move |s| {
                if let Some(request) = s.fix_requests.iter_mut().find(|r| r.id == request_id) {
                    request.run = Some(stamp.clone());
                }
                let (status, commits, failure) = match result {
                    Ok(commit) => (FixStatus::Committed, vec![commit], None),
                    Err(ProviderError::Cancelled) => (FixStatus::Cancelled, vec![], None),
                    Err(error) => (FixStatus::Failed, vec![], Some(Failure::new(Action::Fix, stamp.key.profile, "local fix", error))),
                };
                s.mark_fix(&request_id, status, commits.clone(), failure.as_ref().map(Failure::message));
                if !commits.is_empty() {
                    if let Some(mut thread) = s.discuss_threads.get(&tid).cloned() {
                        thread.fix_commits.extend(commits);
                        s.update_discuss_thread(thread);
                    }
                }
                s.with_controller(&tid, |c, _| {
                    c.status = None;
                    if let Some(failure) = failure {
                        c.failure = Some(failure);
                    }
                    if let Some(preview) = preview {
                        c.fix_preview = Some(preview);
                    }
                });
                s.refresh_git_state(false);
                s.run_next_queued_fix();
            })
        });
    }

    fn save(&mut self, pr: &mut PRStore) {
        let Some(mut thread) = pr.discuss_threads.get(&self.thread_id).cloned() else { return };
        if let Some(turn) = &self.turn {
            self.reducer.stamp_turn(turn.first_message, &turn.stamp);
        }
        thread.messages = self.messages().to_vec();
        pr.update_discuss_thread(thread);
    }

    fn reset_session(&mut self) {
        if let Some((_, _, session)) = self.session.take() {
            session.terminate();
        }
    }

    pub fn start_new_session(&mut self, pr: &mut PRStore) {
        if self.is_running() {
            return;
        }
        self.reset_session();
        self.failure = None;
        if let Some(mut thread) = pr.discuss_threads.get(&self.thread_id).cloned() {
            thread.session_id = None;
            pr.update_discuss_thread(thread);
        }
    }

    pub fn shutdown(&self) {
        if let Some((_, _, session)) = &self.session {
            session.terminate();
        }
        if let Some(cancel) = &self.draft_cancel {
            cancel.cancel();
        }
    }
}

fn resume_id(thread: &DiscussThread, run: &RunKey) -> Option<String> {
    if run.action == Action::Fix {
        return None;
    }
    let compatible = thread.session_run.as_ref().map_or(run.profile.provider == Provider::Claude, |stamp| {
        stamp.key.profile.provider == run.profile.provider
            && stamp.key.base_oid == run.base_oid
            && stamp.key.head_oid == run.head_oid
            && stamp.key.prompt_format == run.prompt_format
    });
    compatible.then(|| thread.session_id.clone()).flatten()
}

fn with_transcript(transcript: &str, question: &str) -> String {
    if transcript.is_empty() {
        question.into()
    } else {
        format!("Previous discussion:\n{transcript}\nQuestion:\n{question}")
    }
}

fn revision_changed() -> ProviderError {
    ProviderError::Failed("The PR revision changed. Review the current diff before retrying.".into())
}

fn anchor_matches(thread: &DiscussThread, detail: &PRDetail) -> bool {
    thread.status == DiscussStatus::Active
        && match thread.anchor.side {
            DiffSide::Left => thread.commit_sha == detail.base_oid && thread.left_head_sha.as_ref() == Some(&detail.head_oid),
            DiffSide::Right => thread.commit_sha == detail.head_oid,
        }
}

/// Read the pinned blob, never a path in the checkout (which could be a symlink).
fn anchored_context(
    env: &crate::pr_store::Env,
    wt: &Worktree,
    thread: &DiscussThread,
) -> Result<(CodeAnchor, String, Vec<String>, String), String> {
    let git = env.worktrees.as_ref().ok_or("git was not found")?;
    let mut anchor = thread.anchor.clone();
    let sha = match anchor.side {
        DiffSide::Right => thread.commit_sha.clone(),
        DiffSide::Left => {
            let head = thread.left_head_sha.as_deref().ok_or("The original left side is unknown. Start a new Discuss on these lines.")?;
            if let Some(path) = &thread.old_path {
                anchor.path = path.clone();
            }
            git.merge_base(&wt.repo_dir, &thread.commit_sha, head)?
        }
    };
    let data = git.file_contents(&wt.repo_dir, &sha, &anchor.path)?;
    let lines = split_lines(&data);
    let start = anchor.start_line;
    let end = anchor.end_line;
    if start < 1 || end < start || end > lines.len() as i64 {
        return Err("The selected lines are not present in the anchored commit.".into());
    }
    let selected = lines[start as usize - 1..end as usize].to_vec();
    let lo = (start - 20).max(1);
    let hi = end.saturating_add(20).min(lines.len() as i64);
    let surrounding = (lo..=hi).map(|n| format!("{n}\t{}", lines[n as usize - 1])).collect::<Vec<_>>().join("\n");
    Ok((anchor, sha, selected, surrounding))
}

pub fn clean_draft(s: &str) -> String {
    let mut t = s.trim().to_string();
    // Models sometimes wrap the whole answer in ```markdown fences.
    if t.starts_with("```markdown") || t.starts_with("```md") {
        t = t.split('\n').skip(1).collect::<Vec<_>>().join("\n");
        if t.ends_with("```") {
            t.truncate(t.len() - 3);
        }
    }
    t.trim().to_string()
}
