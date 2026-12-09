<p align="center">
  <img src="Resources/AppIcon.png" width="112" alt="Review Buddy icon">
</p>

<h1 align="center">Review Buddy</h1>

<p align="center">
  A native macOS app for reviewing GitHub pull requests. AI is optional.<br>
  <a href="https://github.com/korenskoy/MyReviewBuddy/releases/latest"><b>Download for Apple silicon</b></a>
  · <a href="#install">Installation</a> · <a href="#build-from-source">Build from source</a>
</p>

![Dark unified diff in Review Buddy 0.7.3, with the file tree and an inline review thread](docs/screenshots/files.png)

*Captured from the [0.7.3 release build](https://github.com/korenskoy/MyReviewBuddy/releases/tag/v0.7.3) with the built-in demo PR.*

## Install

1. Download the archive ending in `-macos-arm64.zip` from the [latest GitHub release](https://github.com/korenskoy/MyReviewBuddy/releases/latest).
2. Unzip it and move **ReviewBuddy.app** to **Applications**.
3. Sign in with [GitHub CLI](https://cli.github.com/) using `gh auth login`, or save a personal access token in **Settings → Accounts**.

A saved token takes priority over GitHub CLI for the GitHub API and HTTPS Git. Grant it
access to the repositories you review. For push, it also needs write access to the head
repository, which can be a fork. Remove the saved token to switch back to GitHub CLI.

The release ZIP is ad-hoc signed, not notarized. macOS may block the first launch.
See [Apple’s guidance for opening trusted apps](https://support.apple.com/en-us/102445).

## Review a pull request

Open a PR from the inbox or press **⌘L** to paste its GitHub URL. The inbox shows review
requests and your own PRs. Use **Settings → Repositories** to manage the repositories you follow.

- **Files.** Switch between unified and split diffs. Expand hidden lines in either direction.
  The current file header stays visible while you scroll, so you can copy the path or mark
  the file as viewed without going back to the top.
- **File tree.** Search by path or filter by user, team, or email from the base branch’s
  `CODEOWNERS`. For renamed files, either path can match. Resize the file tree, inbox,
  and Discuss panel by dragging their dividers. Review Buddy remembers the widths.
- **Comments and reviews.** Select code or a range of line numbers. Post a single comment or
  collect drafts and submit them together as a review. Reply in threads, resolve them, and
  propose changes with GitHub suggestions.
- **Overview.** Read the description, conversation, commits, and checks. Comments show GitHub
  avatars when available, and render GitHub Markdown tables, alerts, images, and collapsible
  sections. Use GitHub to toggle task-list checkboxes. Failing and pending checks appear
  first. Merge, close, and reopen actions follow GitHub permissions and repository rules.

You can select and copy text from the description, AI Summary, Discuss messages, and AI errors.

## Customize the diff

In **Settings → Review → Code**, choose the font family, style, size, and line height.
Pick from five light and five dark syntax themes. The syntax theme changes code colors
without changing the app’s appearance.

Use **Import theme…** for VS Code theme files in `.json` or `.jsonc` format.
Review Buddy imports token colors, not the editor’s interface or `.vsix` extensions.
You can download individual files from the [theme collection linked in Settings](https://github.com/shikijs/textmate-grammars-themes/tree/main/packages/tm-themes/themes).

Set the interface to **English**, **Russian**, or **System** in **Settings → Review**.

## Use AI when you need it

Install and sign in to a local client for Claude Code (`claude`), Codex (`codex`),
OpenCode (`opencode`), or Google Antigravity (`agy`). In **Settings → AI**, choose a
provider, model, and reasoning effort. Save named profiles to reuse those settings.
Assign a saved profile as the default or to a specific action. You can also pick a
profile from **Run profile** in Summary and AI pre-review, or from the profile menu
in Discuss for replies, comment drafts, and fixes.

| Action | What it does |
|---|---|
| **AI Summary** | Summarizes the change, flags risks, and suggests a reading order. |
| **AI pre-review** | Lists possible issues you can turn into review comments. |
| **Discuss** | Opens a side conversation tied to the selected lines. It does not post to GitHub. |
| **Draft comment** | Turns a Discuss reply into a draft you can edit before posting. |
| **Fix it** | Changes the local checkout. Inspect the result and confirm **Push** separately. |

Summary and AI pre-review send the full PR diff to the selected provider.
File search and the `CODEOWNERS` filter only change what you see.
Provider limits still apply. In **Settings → AI → AI response language**,
choose **Automatic**, **Same as interface**, or a language for future answers.

## Keyboard

| Key | Action | Key | Action |
|---|---|---|---|
| `⌘L` | Open a PR | `⌘K` | Open the command palette |
| `⌘R` | Refresh the PR | `⌘,` | Open Settings |
| `j` / `k` | Next / previous file | `n` / `p` | Next / previous hunk |
| `]` / `[` | Next / previous thread | `v` | Toggle viewed |
| `c` / `d` | Comment / discuss selection | `s` | Switch split / unified |
| `⌘Return` | Open Review or submit the focused editor | `⌘\` | Toggle Discuss |

## Build from source

Use stable Rust and the macOS command-line development tools.

```sh
git clone https://github.com/korenskoy/MyReviewBuddy.git
cd MyReviewBuddy
Scripts/bundle.sh release
open build/ReviewBuddy.app
```

Try a generated PR without signing in to GitHub. Use `huge` for the 2,000-file fixture.

```sh
cargo run --locked --release -- --synthetic small
cargo test --locked --workspace --features gpui-test-support
```

GPUI is the default frontend. For benchmark commands, see [Performance](PERF.md).
For Developer ID signing and notarization, see [the bundle script](Scripts/bundle.sh)
and the [clean-Mac pilot checklist](docs/pilot.md).

[review-buddy-core](crates/review-buddy-core) contains the GitHub client, diff and Markdown
parsers, and AI integrations. [review-buddy](crates/review-buddy) contains the app
and the GPUI frontend.
