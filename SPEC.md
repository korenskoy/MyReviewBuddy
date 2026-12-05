# Review Buddy — Spec

A native desktop app for reviewing GitHub pull requests on macOS. Select lines in the diff to **Comment** on GitHub or **Discuss** them with your chosen AI provider. **Fix it** starts a separate local editing operation.

## 1. Decisions

| Area | Decision |
|---|---|
| Platform | Rust, egui/eframe app shell (GPU-drawn, no web view), macOS on Apple silicon |
| Diff rendering | A custom virtualized egui canvas (prefix-sum row index, only visible rows painted), styled like GitHub. Inline threads/composers are egui widgets placed only near the viewport. See PERF.md |
| GitHub API | GraphQL for reviews, threads, viewed state and search; REST `.diff` for the PR diff, falling back to `git diff` in the local checkout when GitHub refuses (too large) |
| Auth | Token from `gh auth token`; a PAT stored in the login Keychain (via `security`) as fallback |
| AI providers | Claude Code, Codex, OpenCode and Google Antigravity through their local command-line clients. Each AI action has a provider, model and reasoning effort. |
| AI permissions | Discuss, Draft comment, Summary and AI pre-review have read access. Fix it may edit the PR checkout. Review Buddy controls publication. |
| Code on disk | Per repo: your mapped local clone if there is one, otherwise a managed clone. Always a separate worktree per PR |
| Comment mode | Pending review, like GitHub: comments build a draft review that you submit as Approve, Request changes or Comment |
| Fixes | A requested fix produces a local change for review. The user confirms the commit and destination before pushing. |
| Persistence | JSON files under Application Support (one per PR + settings), written atomically and debounced. Discuss conversations are anchored to code and marked outdated when it changes |
| Syntax highlighting | Built-in single-pass lexer (≈20 languages), not tree-sitter: no dependencies, ~0.1 ms per file |
| Distribution | Not sandboxed (it needs to start `git`, `gh` and `claude`), signed with a Developer ID |

## 2. Main screens

```
┌────────────┬──────────────┬─────────────────────────────────┬───────────────┐
│ Inbox      │ File tree    │ Diff (split / unified)          │ Discuss panel │
│            │              │                                 │ (collapsible) │
│ ▸ Review   │ ☑ src/a.ts   │  12  12   context               │ ◆ a.ts L40-44 │
│   requested│ ☐ src/b.ts   │  13     - old line              │ ───────────── │
│ ▸ Mine     │ ☐ README.md  │      13 + new line   ◆ AI       │ you: why ...  │
│ ▸ Pinned   │              │  ┌ thread: @bob "nit: ..." ┐    │ claude: ...   │
│   repos    │  3/12 viewed │  └ Reply · Resolve         ┘    │ [→ Comment]   │
│            │              │                                 │ [Fix it]      │
└────────────┴──────────────┴─────────────────────────────────┴───────────────┘
 Toolbar: PR title · branch · Summary ▾ · AI pre-review · Review (3 pending) ▾
```

### 2.1 Inbox (sidebar)
- **Review requested:** `is:pr is:open review-requested:@me archived:false`
- **Mine:** `is:pr is:open author:@me archived:false`
- **Pinned repos:** a list of `owner/repo` set by the user; shows the open PRs in each
- **Open by URL:** Cmd+L, paste `https://github.com/o/r/pull/N`
- Each row shows the title, repo, author, CI status, review status, and the time of the last update. The list refreshes when the app gets focus and every 5 minutes.

### 2.2 PR view
- **Header:** title, `head → base`, author, PR description (collapsible, rendered Markdown), and the **AI summary card** (see §6.1).
- **File tree:** grouped into folders, with +/- counts, a "Viewed" checkbox that syncs to GitHub (`markFileAsViewed` / `unmarkFileAsViewed`), and a filter box.
- **Code owner filter:** select a declared owner or files without an owner. The tree and diff show matching changes. Path search further narrows the tree. Renames include owners of both paths. The rules come from the PR's base commit, including for PRs from forks.
- **Diff:** see §3.
- **Review button:** shows how many comments are pending and opens the submit popover (body, plus Approve / Request changes / Comment).

## 3. Diff view

### 3.1 Rendering
- One virtualized canvas per PR. The flattened row model (`DiffLayout`, 16 bytes/row) holds file headers, hunk headers, diff lines (or aligned pairs in split mode), expanded context, placeholders and **inline blocks** (review threads, comment composers, Discuss markers, AI findings). Rows are drawn into 512 pt bitmap tiles; off-screen tiles render in idle time.
- Syntax highlighting uses a built-in table-driven lexer that tracks state per side within each hunk (block comments and multi-line strings carry across lines). Small files are highlighted synchronously when first drawn (~0.1 ms); files over 4,000 lines are highlighted on a background queue.
- Changed words inside paired deletion/addition lines get GitHub's darker emphasis (prefix/suffix diff snapped to word boundaries).
- **Split / unified** toggle, remembered per user. In split mode, deletions and additions are lined up within each change block, like GitHub does.
- Large files (>2,000 changed lines) and generated or binary files are collapsed by default with "Load diff".
- "Expand context" (↑/↓ arrows on hunk headers) loads lines from the file contents.
- Colors follow Zed's One Dark / One Light themes; the look is Zed-like: flat surfaces, hairline borders, small radii, tinted buttons, a title bar and a status bar with the panel toggles. Nothing changes size on hover, press or rerender (checked by the layout sweep test).

### 3.2 Selecting lines
- Click a line's gutter to select it; drag or Shift-click to select a range. A selection stays on one side (old or new), matching GitHub's rules for multi-line comments.
- A small floating bar appears next to the selection with two buttons:
  - **Comment** (`c`): opens an inline composer and adds a comment to the pending review.
  - **Discuss** (`d`): creates a Discuss thread anchored to the selection, puts a ◆ marker inline, and opens the side panel.

### 3.3 Review threads
- Shows every existing thread (from all reviewers) inline at its position. Outdated threads are collapsed and labeled "Outdated".
- You can reply, resolve and unresolve (`resolveReviewThread` / `unresolveReviewThread`).
- Comment bodies are rendered as GitHub-flavored Markdown.
- **Suggested changes:** the composer has an "Insert suggestion" button that pre-fills a ```` ```suggestion ```` block with the selected lines. Suggestion blocks in comments are shown as a small before/after diff.

## 4. Comments (pending review)

- The first **Comment** creates a pending review (`addPullRequestReview` with no `event`). Later comments are added with `addPullRequestReviewThread` (with path, line, side, startLine and startSide) or added as replies.
- When a PR is opened, any pending review you already have on GitHub is loaded, so drafts started on github.com appear here too.
- Pending comments get a "Pending" badge and can be edited or deleted until the review is submitted.
- Submit runs `submitPullRequestReview` with the event Approve, Request changes or Comment, plus an optional body. Cmd+Enter submits.

## 5. Discuss (the AI agent)

### 5.1 Workspace on disk
For each repo, the user chooses in Settings → Repositories:
- **Local clone:** a path to an existing clone. Worktrees are created under `<clone>/.git/review-buddy-worktrees/`.
- **Managed (default):** a bare clone at `~/Library/Application Support/ReviewBuddy/repos/<owner>/<repo>.git`.

Each PR gets one worktree:
```
git fetch <url> +refs/pull/<N>/head:refs/review-buddy/head-<N> +refs/heads/<base>:refs/review-buddy/base-<N>
git worktree add -b review-buddy/pr-<N> <worktreePath> refs/review-buddy/head-<N>
```
- The first checkout creates the local branch `review-buddy/pr-<N>`. Reopening it reuses that branch and preserves local commits.
- If the PR's head commit on GitHub moves on and there are no local commits that haven't been pushed, the worktree is fast-forwarded. If there are unpushed local commits, the app shows a banner ("Remote updated · N local commits") and offers to rebase.
- When a PR closes, the app removes its checkout only after Git verifies that local work is safe. Uncommitted files, unpublished commits and failed checks preserve the checkout.

### 5.2 Running the agent
The selected adapter runs the local provider client under the user's account. Each adapter supplies its model catalog, effort options, conversation events and cancellation.

- A manual action uses the profile selected for that invocation. Automated actions use their action profile, falling back to the global profile.
- Each conversation stores its provider and session identifier. Switching providers starts a separate session. The user can choose what context to share.
- The panel shows streamed text, tool activity and errors. Stop interrupts active work. A failed operation exposes details that the user can copy for support.

### 5.3 Context given automatically
The first user message is wrapped in a context block:
- Repo, PR number, title, description, base and head commits
- The anchor: file path, side, line range, the selected lines, plus ±20 lines of surrounding context
- The existing review threads on this file (author, body, resolved state); threads from other files appear as a one-line summary each

Discuss uses the selected lines from the anchored Git objects. Summary and AI pre-review receive changes for the base and head under review.

### 5.4 Actions in the Discuss panel
- **→ Comment:** asks the agent (in a short side request, so the main conversation isn't polluted) to draft a review comment from the conversation. The draft opens in the inline composer at the same anchor; you edit it and add it to the pending review. If the agent proposes a code change for the selected lines, the draft uses a `suggestion` block.
- **Fix it** queues an editing operation for the PR checkout. The queue retains the chosen profile. One fix at a time may edit a checkout.
- The reviewer can inspect each local commit and its changes. **Push** asks for confirmation of the exact commit, repository and destination branch.
- The application checks write access to the destination, including for fork PRs. A changed commit or destination requires fresh confirmation.

### 5.5 Persistence and anchoring
- Stored as JSON under `~/Library/Application Support/ReviewBuddy/prs/<owner>__<repo>__<n>.json`.
- `DiscussThread { id, repo, prNumber, path, side, startLine, endLine, commitSHA, anchorTextHash, sessionId, messages[], createdAt, status }`
- When a PR is reopened, each anchor is moved to the new head commit using the diff between the old commit and the new one. If the anchored lines changed or were deleted, the thread is marked **Outdated** (still readable and resumable, like GitHub's outdated threads).

## 6. Other AI features

### 6.1 PR summary and walkthrough
- A "Summarize" button in the PR header (it can be set to run automatically when a PR is opened) starts a one-off agent run in the worktree.
- The output is shown as a card: a summary of 3–6 sentences, a **suggested reading order** (clicking an item jumps to that file), and risky areas.
- It's cached per PR and head commit.

### 6.2 Whole-PR AI pre-review
- An "AI pre-review" button starts an agent run that reads the full diff and returns structured findings: `[{ path, side, startLine, endLine, severity, title, body, suggestion? }]`. The output is validated against a JSON schema; the exact CLI flag will be confirmed during implementation.
- Findings show up inline as **private suggested comments** (a distinct AI style) with these buttons:
  - **Accept:** opens the inline composer pre-filled with the finding, to add to the pending review
  - **Discuss:** turns the finding into a Discuss thread, with the finding as context
  - **Dismiss**
- Findings are saved per PR and head commit.

## 7. Keyboard

| Key | Action |
|---|---|
| `j` / `k` | Next / previous file |
| `n` / `p` | Next / previous hunk |
| `]` / `[` | Next / previous thread (review, Discuss or AI finding) |
| `v` | Toggle "Viewed" on the current file |
| `c` | Comment on the selected lines |
| `d` | Discuss the selected lines |
| `r` | Reply to the focused thread |
| `s` | Toggle split / unified |
| `⌘L` | Open PR by URL |
| `⌘K` | Command palette (PRs, files, actions) |
| `⌘↩` | Submit the comment, or the review when focus is on the review popover |
| `⌘\` | Toggle the Discuss panel |
| `Esc` | Close the composer or popover |

## 8. Architecture

```
crates/review-buddy-core (library, no GUI)
├── diff/        Unified diff parser, DiffLayout row model, split alignment, intraline diff, anchor remapping
├── highlight/   Built-in lexer + language table
├── github/      GraphQL + REST client (blocking, behind an HTTP transport trait), auth via gh / Keychain
├── git/         ProcessRunner, worktree manager, push
├── ai/          Provider interface, models, effort options, normalized events and adapters
├── claude/      Claude stream-json client, transcript reducer and review prompts
├── review/      Markdown parser, key bindings, fuzzy matching
└── persistence  JSON LocalStore (AppSettings, PRLocalState), atomic debounced writes

crates/review-buddy (eframe app)
├── app.rs       AppState: services, inbox, open PRs
├── pr_store*.rs PRStore: one per open PR (diff, threads, composers, Discuss, AI, git)
├── discuss.rs   DiscussController: one per Discuss thread
├── rt.rs        Spawner: blocking work on worker threads, results applied on the UI thread as jobs
└── ui/          Window, toolbar, sheets, inbox, file tree, diff canvas, inline blocks, Discuss panel,
                 Summary screen, settings, scripted UI driver and perf runner
```
- State lives in plain structs owned by the UI thread; egui redraws from them every frame.
- All subprocesses go through one `ProcessRunner` (captures stderr for errors).
- GraphQL queries are hand-written strings with serde response types.

## 9. Milestones

1. **M0, scaffold:** app shell with three columns, `gh auth token` auth, Settings window.
2. **M1, inbox + read-only diff:** the three inbox sections plus open by URL; file tree; unified diff with syntax highlighting; navigation shortcuts.
3. **M2, review threads + pending review:** inline threads (read, reply, resolve), the Comment composer, pending review, submit.
4. **M3, GitHub feature parity:** split view, Viewed syncing, suggestion blocks and their preview, expand context, command palette.
5. **M4, worktrees + Discuss:** repo mapping, worktree manager, ClaudeSession, side panel, persistence and anchoring.
6. **M5, Discuss actions:** → Comment, Fix it (commit), local commits badge, Push with confirmation, handling remote updates.
7. **M6, AI extras:** PR summary and walkthrough, whole-PR pre-review.

## 10. Open questions
- **Sharing worktrees:** Discuss threads on the same PR share one worktree. Implemented: "Fix it" runs one at a time per PR; additional requests are queued.
- **Pre-review cost:** should "AI pre-review" run automatically for small PRs, or only when clicked?
- **Notifications:** should the app notify you (macOS notifications) when you get a new review request?
