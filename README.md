<p align="center">
  <img src="Resources/AppIcon.png" width="128" alt="Review Buddy icon">
</p>

<h1 align="center">Review Buddy</h1>

<p align="center">
  A desktop app for reviewing GitHub pull requests with your choice of AI provider.<br>
  <a href="#install"><b>Install Review Buddy</b></a>
</p>

<p align="center">
  <img src="docs/screenshots/discuss.png" alt="Review Buddy: diff, AI summary and a Discuss conversation with Claude">
</p>

Review Buddy brings GitHub's “Files changed” view to a native Rust app built with GPUI. Select code and choose
**Comment** to draft a GitHub review comment, or **Discuss** to ask an AI provider about the
selected lines. Use **Fix it** when you want a local change to inspect.

## Features

### A fast, GitHub-style diff

- Unified and split views, syntax highlighting, and expandable context.
- Choose a monospaced font, style, size, and line height in **Settings → Review → Code**.
- Pick a diff syntax theme in the same section. There are five light and five dark themes,
  plus **Follow app appearance**. The theme changes the diff without recoloring the app.
- **Import theme…** reads a VS Code theme file (`.json` or `.jsonc`), not a VS Code extension (`.vsix`).
  The [theme files linked in Settings](https://github.com/shikijs/textmate-grammars-themes/tree/main/packages/tm-themes/themes)
  are downloadable from GitHub with **Download raw file**. Keep any referenced JSON files in the chosen theme folder.
  Review Buddy maps [TextMate token colors](https://code.visualstudio.com/api/language-extensions/syntax-highlight-guide)
  to its review lexer. It does not import editor UI styles or VS Code extensions.
- A file tree, "Viewed" checkboxes that sync with GitHub, and collapsible files.
- Filter changed files by a user, team, or email declared in the base branch's
  `CODEOWNERS`. The filter covers the file tree and diff. For a rename, either
  the old or the new path can match the selected owner.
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

### Discuss code and review local fixes

- A private conversation about the selected code, shown in a side panel and marked inline in
  the diff. Nothing is posted to GitHub.
- Discuss uses read-only access. Review Buddy reads the selected lines and surrounding context
  from the Git commit shown in the diff.
- **Fix it** starts a separate operation with permission to edit the local checkout. Inspect
  the changes and destination before confirming **Push** in the app.
- **Comment** turns the conclusion into a draft GitHub comment that you can edit before posting.

### AI summary and reading order

- A short summary of the PR, the risky areas, and a suggested reading order.
- The suggested files move to the top of the diff and the file tree under **Review first**.
  Right-click a file to change the order; it's saved per PR.
- **AI pre-review** runs a full first pass and lists findings that you can turn into comments.

![AI summary with reading order and risky areas](docs/screenshots/review.png)

### Interface and AI languages

- **Settings → Review → Interface language** switches the app between English and Russian.
  The system option follows macOS language preferences and falls back to English.
- **Settings → AI → AI response language** sets the language of future AI answers independently.
  Choose **Automatic** to leave the language up to the provider, **Same as interface**, or a
  specific language. The setting does not translate saved answers, PR content, or code.

### Overview

The **Overview** tab shows the pull request’s conversation, commits, checks and merge controls:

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

1. Unzip the Review Buddy archive supplied with your build, or run `Scripts/bundle.sh release`
   to create `build/ReviewBuddy.app` from this checkout.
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
- For AI features, install and sign in to a local client for Claude Code (`claude`), Codex
  (`codex`), OpenCode (`opencode`) or Google Antigravity (`agy`).

Choose a provider, model and reasoning effort in Settings. You can override that choice for
Discuss, Fix it, Summary, AI pre-review or Draft comment. Effort options come from the selected
model. If a provider fails, the app shows the affected action and lets you copy details for support.

## Keyboard

| Key | Action | Key | Action |
|---|---|---|---|
| `j` / `k` | next / previous file | `c` | comment on selection |
| `n` / `p` | next / previous hunk | `d` | discuss selection |
| `]` / `[` | next / previous thread | `v` | toggle viewed |
| `s` | split / unified | `x` | collapse file |
| `⌘R` | refresh the PR | `⌘L` | open PR by URL |
| `⌘K` | command palette | `⌘\` | toggle Discuss panel |
| `⌃⌘S` | toggle inbox sidebar | `⌘↩` | open Review or submit the focused editor |

## Build from source

Requires stable Rust and the macOS development tools.

```sh
Scripts/bundle.sh release            # → build/ReviewBuddy.app
open build/ReviewBuddy.app
open build/ReviewBuddy.app --args --open https://github.com/owner/repo/pull/123
cargo run --release -- --open owner/repo#123   # or straight from the workspace
```

GPUI is the default macOS frontend. The screenshots above show the v0.6 layout.
Code font choices use the installed family, weight, and slant. Settings identifies saved
named variable instances or ambiguous styles that this GPUI version cannot select exactly.
It keeps the saved value and shows the available style in the preview and diff.

Synthetic runs use a local fixture, temporary settings, and in-memory demo accounts.
The shell follows the system appearance. Set `REVIEW_BUDDY_APPEARANCE=light` or
`REVIEW_BUDDY_APPEARANCE=dark` to override the palette.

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
cargo test --locked --workspace --features gpui-test-support
cargo run --locked --release -- --synthetic small --gpui-verify-window
cargo run --locked --release -- --synthetic huge --gpui-bench-cpu
```

The egui frontend remains available for running its historical layout and performance checks.

```sh
cargo test --locked -p review-buddy --no-default-features --features egui-ui
cargo test --locked --release -p review-buddy --no-default-features --features egui-ui layout_sweep -- --ignored --nocapture
Scripts/perf-check.sh huge
cargo run --locked --no-default-features --features egui-ui -- --synthetic small --snap-dir /tmp/rb \
  --ui-script "selectfirst;comment;typecomment:Hello;snap:comment;split;snap:split;quit"
```

`Resources/AppIcon.svg` is the editable app icon. After changing it, export the PNG with
`rsvg-convert Resources/AppIcon.svg -o Resources/AppIcon.png`, then run
`swift Scripts/make-icon.swift` to rebuild the bundled macOS icon at all supported sizes.

## Project layout

- `crates/review-buddy-core`: diff parsing and layout, syntax highlighting, the GitHub client,
  git worktrees, AI provider adapters, Markdown parsing, and persistence. No GUI code.
- `crates/review-buddy`: the app. `pr_store.rs` / `pr_store_ai.rs` (state and actions for one
  PR), `discuss.rs` (AI conversations), `app.rs` (inbox and open PRs), and `gpui_ui/` (the
  macOS frontend). `ui/` contains the legacy egui frontend.
