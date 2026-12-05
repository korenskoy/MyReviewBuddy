<p align="center">
  <img src="Resources/AppIcon.png" width="128" alt="Review Buddy icon">
</p>

<h1 align="center">Review Buddy</h1>

<p align="center">
  A fast desktop app for reviewing GitHub pull requests, with Claude as your review partner.<br>
  <a href="https://github.com/dvlkv/review-buddy/releases/latest"><b>Download the latest release</b></a>
</p>

<p align="center">
  <img src="docs/screenshots/discuss.png" alt="Review Buddy: diff, AI summary and a Discuss conversation with Claude">
</p>

Review Buddy looks and works like GitHub's "Files changed" tab, but it's a fast native app
(written in Rust, drawn with egui on the GPU), and it has Claude built in. Select some code and either **Comment** (a normal GitHub review
comment) or **Discuss** it privately with a Claude agent that has the PR checked out. The agent
can read the rest of the codebase, answer questions, and fix the code for you.

## Features

### A fast, GitHub-style diff

- Unified and split views, syntax highlighting, and expandable context.
- A file tree, "Viewed" checkboxes that sync with GitHub, and collapsible files.
- Diffs with thousands of files scroll smoothly: the diff is drawn natively, not in a web view
  (see [PERF.md](PERF.md)).
- Large PRs that GitHub won't send as one diff are built from a local checkout instead.

![Split view in dark mode](docs/screenshots/split.png)

### Review like on GitHub

- Comment on a line or a range by clicking or dragging the line numbers, or the **+** button.
- **Add single comment** posts right away. **Start a review** collects comments into a pending
  review that you submit as Comment, Approve or Request changes.
- Reply to threads, resolve them, edit or delete your comments, and insert suggestions.

![Comment box with "Add single comment" and "Start a review"](docs/screenshots/comment.png)

### Select text, then Comment or Discuss

- Select part of a line by dragging, or double-click to select a word, like in a text editor.
- A **Comment / Discuss** bar appears next to the cursor.

![Selecting code shows Comment and Discuss buttons](docs/screenshots/select.png)

### Discuss with Claude

- A private conversation about the selected code, shown in a side panel and marked inline in
  the diff. Nothing is posted to GitHub.
- Discuss lets Claude search and read the local PR checkout without shell or write tools.
  Review Buddy reads the selected lines and surrounding context from the anchored Git commit.
- **Fix it** starts a separate session that can edit and commit locally through a sandboxed
  shell with no network access. If the sandbox is unavailable, Fix it cannot run.
  You review the commits before confirming **Push** in the app.
- **Comment** turns the conclusion into a draft GitHub comment that you can edit before posting.

### AI summary and reading order

- A short summary of the PR, the risky areas, and a suggested reading order.
- The suggested files move to the top of the diff and the file tree under **Review first**.
  Right-click a file to change the order; it's saved per PR.
- **AI pre-review** runs a full first pass and lists findings that you can turn into comments.

![AI summary with reading order and risky areas](docs/screenshots/review.png)

### Summary screen

The **Summary** row above the file tree opens the PR's overview, like GitHub's Conversation tab:

- The conversation timeline (comments, reviews, threads) and the list of commits.
- Merge readiness: review status, checks with links to their logs, and conflicts.
- **Merge**, with the methods the repository allows, an admin "bypass rules" option, and a
  confirmation step.
- **Close / Reopen** the pull request, and a box for leaving a PR comment.

![Summary screen with conversation and merge status](docs/screenshots/summary.png)

### Stays up to date

- The inbox lists PRs waiting for your review and your own PRs, and refreshes automatically.
- When someone pushes to the open PR, a bar offers **Refresh**. Refresh reloads the diff and
  fast-forwards the local checkout, as long as that doesn't discard your local commits or
  uncommitted changes.
- On reopening a closed or merged PR, Review Buddy only removes its checkout if Git verifies
  that it has no local changes or commits absent from the PR head. It leaves the branch intact.

## Install

1. Download `ReviewBuddy-<version>.zip` from the
   [latest release](https://github.com/dvlkv/review-buddy/releases/latest) and unzip it.
2. Move **ReviewBuddy.app** to Applications.
3. Use a Developer ID–signed, notarized build for a clean-Mac pilot. Older release
   archives may not meet that requirement. An ad hoc build is for local testing.

### Requirements

- macOS on Apple silicon (Keychain, notifications and tool lookup are macOS-specific).
- [GitHub CLI](https://cli.github.com), signed in with `gh auth login`, or a personal access
  token saved in Settings. A saved token takes priority for the API and HTTPS Git.
  Grant it access to the base repository and, for pushes, to the branch in the head
  repository. That may be a fork. GitHub may also require organization approval or SSO.
  Save an empty value to switch back to GitHub CLI.
- [Claude Code](https://claude.com/claude-code) (`claude`) for Discuss, the AI summary and the
  pre-review. Discuss and Fix it use the restricted mode and strict sandbox settings available
  in Claude Code 2.1.337. Update Claude Code if it rejects these options.
  The rest of the app works without it.

Claude Code runs locally under your own account. Review Buddy has no server, and talks only to
GitHub and to the `claude` process on your Mac.

## Keyboard

| Key | Action | Key | Action |
|---|---|---|---|
| `j` / `k` | next / previous file | `c` | comment on selection |
| `n` / `p` | next / previous hunk | `d` | discuss selection with Claude |
| `]` / `[` | next / previous thread | `v` | toggle viewed |
| `s` | split / unified | `x` | collapse file |
| `⌘R` | refresh the PR | `⌘L` | open PR by URL |
| `⌘K` | command palette | `⌘\` | toggle Discuss panel |
| `⌃⌘S` | toggle inbox sidebar | `⌘↩` / `⇧⌘↩` | submit to review / single comment |

## Build from source

Requires a Rust toolchain, 1.92 or later (`rustup update`).

```sh
Scripts/bundle.sh release            # → build/ReviewBuddy.app
open build/ReviewBuddy.app
open build/ReviewBuddy.app --args --open https://github.com/owner/repo/pull/123
cargo run --release -- --open owner/repo#123   # or straight from the workspace
```

The bundle script verifies its signature and fails if signing or verification fails.
It signs ad hoc by default. To prepare a distributable pilot build, set
`REVIEW_BUDDY_SIGN_IDENTITY` to an installed **Developer ID Application** identity
and `REVIEW_BUDDY_NOTARY_PROFILE` to a Keychain profile configured with
`xcrun notarytool store-credentials`. Setting the profile explicitly uploads a
temporary ZIP to Apple. The script waits for acceptance, staples and validates the
ticket, then checks Gatekeeper. Zip the **stapled** app for distribution. Local
builds without the profile do not submit anything to Apple.

See the [volunteer pilot guide](docs/pilot.md) for the clean-Mac smoke test and
comparison with each volunteer’s usual review workflow.

Try it without a GitHub account or network, using a generated in-memory PR:

```sh
cargo run --release -- --synthetic small   # or large / huge (2,000 files)
```

Run the tests:

```sh
cargo test --workspace         # core + app (store) tests
Scripts/perf-check.sh          # scripted UI performance run against budgets

# Layout stability sweep (~8 min): every screen, both themes; fails if anything moves
# or changes size on rerender, on the first frame after a change, on hover, press or click.
cargo test --release -p review-buddy layout_sweep -- --ignored --nocapture
SWEEP_ONLY=discuss,composer cargo test --release -p review-buddy layout_sweep -- --ignored --nocapture
```

Scripted UI checks render PNGs without screen-recording permission:

```sh
cargo run -- --synthetic small --snap-dir /tmp/rb \
  --ui-script "selectfirst;comment;typecomment:Hello;snap:comment;split;snap:split;quit"
```

The app icon is drawn by `Scripts/make-icon.swift`, which writes `Resources/AppIcon.icns`
(a one-off asset tool; the `.icns` is committed, so building the app doesn't need Swift).

## Project layout

- `crates/review-buddy-core`: diff parsing and layout, syntax highlighting, the GitHub client,
  git worktrees, the Claude stream-json session, Markdown parsing, and persistence. No GUI code.
- `crates/review-buddy`: the app. `pr_store.rs` / `pr_store_ai.rs` (state and actions for one
  PR), `discuss.rs` (a Claude conversation), `app.rs` (inbox and open PRs), and `ui/` (the egui
  views, including the virtualized diff canvas in `ui/diff_canvas.rs`).
