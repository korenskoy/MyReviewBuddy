//! Drives one Discuss thread: a Claude session in the PR worktree plus its transcript.

use review_buddy_core::claude::prompts;
use review_buddy_core::claude::session::{ClaudeConfig, ClaudeError, ClaudeSessionApi, SessionOutput};
use review_buddy_core::claude::stream_events::ClaudeEvent;
use review_buddy_core::claude::transcript::{DiscussMessage, Role, TranscriptReducer};
use review_buddy_core::git::worktree::Worktree;
use review_buddy_core::*;

use crate::pr_store::{split_lines, with_pr, PRStore, TaskState};

pub struct DiscussController {
    pub thread_id: String,
    pub reducer: TranscriptReducer,
    pub status: Option<String>,
    pub draft_state: TaskState,
    pub input: String,
    pub wants_focus: bool,
    session: Option<(String, Box<dyn ClaudeSessionApi>)>,
    /// Set while a "Fix it" turn is running: (request id, HEAD before the fix).
    fix_baseline: Option<(String, String)>,
}

impl DiscussController {
    pub fn new(thread: &DiscussThread) -> Self {
        DiscussController {
            thread_id: thread.id.clone(),
            reducer: TranscriptReducer::new(thread.messages.clone(), thread.session_id.clone()),
            status: None,
            draft_state: TaskState::Idle,
            input: String::new(),
            wants_focus: false,
            session: None,
            fix_baseline: None,
        }
    }

    pub fn messages(&self) -> &[DiscussMessage] {
        self.reducer.messages()
    }
    pub fn is_running(&self) -> bool {
        self.reducer.is_running() || self.status.is_some() || self.is_fixing()
    }
    pub fn is_fixing(&self) -> bool {
        self.fix_baseline.is_some()
    }

    // MARK: Sending

    pub fn send(&mut self, pr: &mut PRStore, raw: &str) {
        if !self.is_running() && !raw.trim().is_empty() {
            self.send_turn(pr, raw.trim());
        }
    }

    fn send_turn(&mut self, pr: &mut PRStore, text: &str) {
        let (Some(thread), Some(detail)) = (pr.discuss_threads.get(&self.thread_id).cloned(), pr.detail.clone()) else { return };
        let first = self.reducer.session_id().is_none();
        let prompt_text = if first { self.with_transcript(text) } else { format!("Question:\n{text}") };
        self.reducer.user_sent(text, None);
        self.save(pr);
        self.status = Some("Preparing checkout…".into());
        let on_file: Vec<ReviewThread> = pr.threads.values().filter(|t| t.path == thread.anchor.path).cloned().collect();
        let others: Vec<ReviewThread> = pr.threads.values().filter(|t| t.path != thread.anchor.path).cloned().collect();
        let tid = self.thread_id.clone();
        pr.ensure_worktree_then(move |s, wt| {
            let env = s.env();
            s.spawner.spawn(move || {
                let r = wt.and_then(|wt| {
                    let prompt = if first {
                        let (anchor, sha, selected, surrounding) = anchored_context(&env, &wt, &thread)?;
                        prompts::discuss_context(&detail, &anchor, &sha, &selected, Some(&surrounding), &on_file, &others, &prompt_text)
                    } else {
                        prompt_text
                    };
                    Ok((wt, prompt))
                });
                with_pr(&env.pr_ref, move |s| {
                    s.with_controller(&tid, |c, s| {
                        c.status = None;
                        let r = r.and_then(|(wt, prompt)| {
                            c.start_session_if_needed(s, &wt, &detail).map_err(|e| e.to_string())?;
                            let (_, sess) = c.session.as_ref().unwrap();
                            sess.set_turn_active(true);
                            sess.send(&prompt).map_err(|e| e.to_string())
                        });
                        if let Err(e) = r {
                            c.fail_turn(s, &e);
                        }
                    });
                    s.run_next_queued_fix();
                })
            });
        });
    }

    fn with_transcript(&self, question: &str) -> String {
        let mut history = String::new();
        for m in self.messages() {
            let speaker = match m.role {
                Role::User => "Reviewer",
                Role::Assistant => "Assistant",
                _ => continue,
            };
            history.push_str(&format!("{speaker}: {}\n", m.text));
        }
        format!("Previous discussion:\n{history}\nQuestion:\n{question}")
    }

    fn fail_turn(&mut self, pr: &mut PRStore, error: &str) {
        self.reducer.process_exited(-1, error);
        if let Some((id, _)) = self.fix_baseline.take() {
            self.reset_session();
            pr.mark_fix(&id, FixStatus::Failed, vec![], Some(error.into()));
        }
        self.save(pr);
    }

    /// "Fix it": ask the agent to implement and commit what was discussed.
    pub fn fix_it(&mut self, pr: &mut PRStore) {
        let Some(thread) = pr.discuss_threads.get(&self.thread_id).cloned() else { return };
        if self.is_running() || pr.fix_status(&self.thread_id)
            .is_some_and(|r| matches!(r.status, FixStatus::Queued | FixStatus::Running))
        {
            return;
        }
        if pr.is_fix_running(&self.thread_id) || pr.checkout_updating || pr.push_state.is_running() {
            pr.enqueue_fix(&self.thread_id, thread.anchor, false);
            return;
        }
        let id = pr.enqueue_fix(&self.thread_id, thread.anchor, true);
        self.run_fix(pr, &id);
    }

    pub fn run_fix(&mut self, pr: &mut PRStore, request_id: &str) {
        let tid = self.thread_id.clone();
        let rid = request_id.to_string();
        pr.mark_fix(&rid, FixStatus::Running, vec![], None);
        self.status = Some("Preparing checkout…".into());
        pr.ensure_worktree_then(move |s, wt| {
            let env = s.env();
            s.spawner.spawn(move || {
                let head = wt.and_then(|wt| {
                    env.worktrees.as_ref().ok_or("git was not found")?.head_sha(&wt)
                });
                with_pr(&env.pr_ref, move |s| {
                    s.with_controller(&tid, |c, s| {
                        c.status = None;
                        match head {
                            Ok(head) => {
                                c.reset_session();
                                c.fix_baseline = Some((rid, head));
                                c.send_turn(s, prompts::FIX_INSTRUCTION);
                            }
                            Err(e) => s.mark_fix(&rid, FixStatus::Failed, vec![], Some(e)),
                        }
                    });
                    s.run_next_queued_fix();
                })
            });
        });
    }

    pub fn stop(&mut self, pr: &mut PRStore) {
        if let Some((_, s)) = &self.session {
            s.interrupt();
        }
        self.reducer.interrupted();
        self.save(pr);
    }

    // MARK: Convert to comment

    /// Forks the session to draft a review comment, then opens the inline composer.
    pub fn convert_to_comment(&mut self, pr: &mut PRStore) {
        let (Some(thread), Some(detail), Some(claude)) =
            (pr.discuss_threads.get(&self.thread_id).cloned(), pr.detail.clone(), pr.services.claude_path.clone())
        else {
            return;
        };
        let revision = match thread.anchor.side {
            DiffSide::Left => thread.commit_sha == detail.base_oid && thread.left_head_sha.as_ref() == Some(&detail.head_oid),
            DiffSide::Right => thread.commit_sha == detail.head_oid && thread.status == DiscussStatus::Active,
        }.then(|| detail.revision());
        self.draft_state = TaskState::Running("Drafting comment…".into());
        let session_id = self.reducer.session_id().map(str::to_string);
        let prompt = prompts::draft_comment(&thread.anchor);
        let prompt = if session_id.is_none() { self.with_transcript(&prompt) } else { prompt };
        let model = pr.services.claude_model();
        let tid = self.thread_id.clone();
        pr.ensure_worktree_then(move |s, wt| {
            let wt = match wt {
                Ok(w) => w,
                Err(e) => {
                    s.with_controller(&tid, |c, _| c.draft_state = TaskState::Failed(e));
                    return;
                }
            };
            let mut cfg = ClaudeConfig::discuss(claude, wt.path.clone(), false);
            cfg.fork_session = session_id.is_some();
            cfg.resume_session_id = session_id;
            cfg.append_system_prompt = Some(prompts::system_prompt(&detail));
            cfg.model = model;
            let env = s.env();
            s.spawner.spawn(move || {
                let r = env.one_shot.run(&cfg, &prompt);
                with_pr(&env.pr_ref, move |s| match r {
                    Ok(res) => {
                        let body = clean_draft(res.text.as_deref().unwrap_or(""));
                        s.with_controller(&tid, |c, _| c.draft_state = TaskState::Idle);
                        let current = s.detail.as_ref().map(PRDetail::revision);
                        if revision.is_some() && revision == current {
                            s.scroll_to_anchor(&thread.anchor);
                        } else {
                            s.banner = Some("The Discuss draft belongs to an older or unknown revision. Its text is available in Review.".into());
                        }
                        s.start_comment_at(Some(thread.anchor.clone()), &body, Some("Drafted from Discuss"), revision);
                    }
                    Err(e) => {
                        s.with_controller(&tid, |c, _| c.draft_state = TaskState::Failed(e.to_string()));
                    }
                })
            });
        });
    }

    // MARK: Session plumbing

    fn start_session_if_needed(&mut self, pr: &PRStore, wt: &Worktree, detail: &PRDetail) -> Result<(), ClaudeError> {
        if self.session.is_some() {
            return Ok(());
        }
        let claude = pr.services.claude_path.clone().ok_or(ClaudeError::NotInstalled)?;
        let mut cfg = ClaudeConfig::discuss(claude, wt.path.clone(), self.is_fixing());
        cfg.resume_session_id = self.reducer.session_id().map(str::to_string);
        cfg.append_system_prompt = Some(prompts::system_prompt(detail));
        cfg.model = pr.services.claude_model();
        let spawner = pr.spawner.clone();
        let r = pr.pr_ref.clone();
        let tid = self.thread_id.clone();
        let token = new_id();
        let token_for_sink = token.clone();
        let sink = Box::new(move |out: SessionOutput| {
            let tid = tid.clone();
            let token = token_for_sink.clone();
            spawner.post(with_pr(&r, move |s| s.handle_session_output(&tid, &token, out)));
        });
        self.session = Some((token, (pr.services.make_session)(cfg, sink)));
        Ok(())
    }

    pub fn handle(&mut self, pr: &mut PRStore, token: &str, out: SessionOutput) {
        if !self.session.as_ref().is_some_and(|(active, _)| active == token) {
            return;
        }
        match out {
            SessionOutput::Event(ev) => {
                self.reducer.apply(&ev);
                match ev {
                    ClaudeEvent::Result(_) => {
                        if let Some((_, s)) = &self.session {
                            s.set_turn_active(false);
                        }
                        if self.is_fixing() {
                            self.finish_fix(pr);
                        }
                        self.save(pr);
                    }
                    ClaudeEvent::Assistant { .. } => self.save(pr),
                    _ => {}
                }
            }
            SessionOutput::Exited { status, stderr } => {
                self.reducer.process_exited(status, &stderr);
                self.session = None;
                if self.is_fixing() {
                    self.finish_fix(pr);
                }
                self.save(pr);
            }
        }
    }

    fn finish_fix(&mut self, pr: &mut PRStore) {
        let Some((request_id, before)) = self.fix_baseline.take() else { return };
        self.reset_session();
        let tid = self.thread_id.clone();
        pr.refresh_git_state_then(false, move |s| {
            let env = s.env();
            let wt = s.worktree();
            let commits = s.local_commits.clone();
            s.spawner.spawn(move || {
                let after = match (&wt, &env.worktrees) {
                    (Some(wt), Some(w)) => w.head_sha(wt).ok(),
                    _ => None,
                };
                // local_commits is newest-first; keep the ones created after the baseline.
                let produced: Vec<String> = match after {
                    Some(a) if a != before => commits.iter().take_while(|c| c.sha != before).map(|c| c.sha.clone()).collect(),
                    _ => vec![],
                };
                with_pr(&env.pr_ref, move |s| {
                    if produced.is_empty() {
                        s.mark_fix(&request_id, FixStatus::Failed, vec![], Some("No commit was created.".into()));
                    } else {
                        s.mark_fix(&request_id, FixStatus::Committed, produced.clone(), None);
                        if let Some(mut t) = s.discuss_threads.get(&tid).cloned() {
                            for c in produced {
                                if !t.fix_commits.contains(&c) {
                                    t.fix_commits.push(c);
                                }
                            }
                            s.update_discuss_thread(t);
                        }
                    }
                    s.run_next_queued_fix();
                })
            });
        });
    }

    fn save(&self, pr: &mut PRStore) {
        let Some(mut t) = pr.discuss_threads.get(&self.thread_id).cloned() else { return };
        t.messages = self.reducer.messages().to_vec();
        t.session_id = if self.is_fixing() { None } else { self.reducer.session_id().map(str::to_string) };
        pr.update_discuss_thread(t);
    }

    fn reset_session(&mut self) {
        self.shutdown();
        self.session = None;
        self.reducer.clear_session_id();
    }

    pub fn shutdown(&self) {
        if let Some((_, s)) = &self.session {
            s.terminate();
        }
    }
}

/// Read the pinned blob, never a path in the checkout (which could be a symlink).
fn anchored_context(
    env: &crate::pr_store::Env, wt: &Worktree, thread: &DiscussThread,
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
