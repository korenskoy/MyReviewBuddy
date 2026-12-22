use std::sync::mpsc::Receiver;

use gpui::{
    px, size, Entity, KeyBinding, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext,
};
use review_buddy_core::language::{InterfaceLanguage, Language};
use review_buddy_core::models::{
    CheckState, ConversationComment, ConversationReview, MergeCheck, MergeMethod, PRConversation,
    PRMergeStatus, ReviewComment, ReviewThread,
};

use crate::{
    pr_store::TaskState,
    rt::{Job, Spawner},
    tests::support::{commit, Harness, Opts},
};

use super::{confirm_merge, ReviewBuddyWindow, TextEditor};

fn show<'cx, 'fixture>(
    cx: &'cx mut TestAppContext,
    fixture: &'fixture mut Harness,
) -> (
    Entity<ReviewBuddyWindow>,
    &'cx mut VisualTestContext,
    &'fixture Receiver<Job>,
    async_channel::Sender<()>,
) {
    fixture.app.ui.show_sidebar = false;
    let spare = crate::app::AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let (wake, idle) = async_channel::bounded(1);
    let (_, unused_jobs) = Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(app, unused_jobs, idle, false, window, cx)
    });
    (root, cx, &fixture.rx, wake)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, app| window.draw(app).clear(app));
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    assert!(
        bounds.size.width > px(0.) && bounds.size.height > px(0.),
        "empty {id}"
    );
    let width = cx.update(|window, _| window.viewport_size().width);
    assert!(bounds.right() <= width, "{id} overflows {width:?}: {bounds:?}");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn press_enter(cx: &mut VisualTestContext) {
    draw(cx);
    cx.simulate_keystrokes("enter");
    // GPUI activates focused links and buttons on key release.
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
}

#[gpui::test]
fn bot_markdown_does_not_paint_over_other_conversation_events(cx: &mut TestAppContext) {
    let deploy = r#"
### <span aria-hidden="true">✅</span> Deploy Preview ready

| Name | Link |
| :---: | :--- |
| Latest commit | 0123456789abcdef0123456789abcdef01234567 |
| Latest deploy log | <https://builds.example.test/projects/artificial-looking-slug/deploys/0123456789abcdef01234567> |
| Deploy Preview | <https://deploy-preview-10000--some-long-example-project.example.test><br><span>Ready to review</span> |
| Preview on mobile | <details><summary>Toggle QR Code</summary>Scan the QR code on a test device.</details> |

*To change this notification, use [project settings](https://builds.example.test/settings).*
"#;
    let report = r#"
[Explain Change →](https://review.example.test/sample-change)

> [!IMPORTANT]
> ### Review skipped
>
> Automatic reviews are disabled on this repository. Open the dashboard to check the configuration or ask for a new review.
>
> <details><summary>Configuration</summary>
>
> Change `reviews.review_status` in the project configuration.
>
> </details>
>
> Use the checkbox below to retry:
> - [ ] <!-- hidden trigger --> Run configuration review again

**Summarized by Review Bot**

<details><summary>Walkthrough</summary>

| Module | Summary |
| :---: | :--- |
| Settings | Shared config |

</details>

<details><summary>Review notes</summary>

- [ ] Read the deployment checklist

</details>
"#;
    let date = chrono::DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let mut fixture = Harness::with(Opts {
        threads_every: 0,
        ..Default::default()
    });
    fixture.demo.set_detail(|detail| {
        detail.body.clear();
        detail.conversation = Some(PRConversation {
            comments: [
                ("deploy", deploy),
                ("report", report),
                ("redeploy", deploy),
                ("human", "The deployment is ready for another look."),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (id, body))| ConversationComment {
                id: id.into(),
                author: id.into(),
                author_avatar_url: None,
                body: body.into(),
                created_at: date + chrono::Duration::minutes(i as i64),
                url: None,
            })
            .collect(),
            ..Default::default()
        });
    });
    fixture.load();
    fixture.s().show_overview = true;
    let (_, cx, _, _) = show(cx, &mut fixture);

    for width in [400., 640., 1120.] {
        cx.simulate_resize(size(px(width), px(2200.)));
        assert_eq!(
            super::super::selectable_text::paint_overflow_count(|| draw(cx)),
            0,
            "text paints beyond its allocated height at {width} pt"
        );
        let report = cx.debug_bounds("overview-event-report").unwrap();
        let header = cx.debug_bounds("overview-event-header-report").unwrap();
        assert_eq!(header.left(), report.left() + px(1.));
        assert_eq!(header.right(), report.right() - px(1.));
        let following = cx.debug_bounds("overview-author-redeploy").unwrap();
        let alert = cx.debug_bounds("markdown-alert").unwrap();
        assert!(alert.top() > report.top() && alert.bottom() < report.bottom());
        assert!(report.bottom() < following.top());

        for id in [
            "markdown-details-label-Configuration",
            "markdown-details-label-Walkthrough",
            "markdown-details-label-Review notes",
        ] {
            let label = cx.debug_bounds(id).unwrap();
            assert!(
                label.size.width > px(55.) && label.size.height <= px(24.),
                "{id}: {label:?}"
            );
            assert!(label.bottom() < following.top());
        }
    }

    let before = cx.debug_bounds("overview-author-redeploy").unwrap().top();
    click(cx, "markdown-details-Walkthrough");
    assert_eq!(
        super::super::selectable_text::paint_overflow_count(|| draw(cx)),
        0
    );
    assert!(cx.debug_bounds("overview-author-redeploy").unwrap().top() > before);
}

fn drain(root: &Entity<ReviewBuddyWindow>, cx: &mut VisualTestContext, jobs: &Receiver<Job>) {
    // The test spawner posts model results. Drawing may also request a commit diff.
    loop {
        draw(cx);
        let pending: Vec<_> = jobs.try_iter().collect();
        if pending.is_empty() {
            break;
        }
        root.update(cx, |root, cx| {
            for job in pending {
                job(&mut root.state);
            }
            cx.notify();
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
fn push_requires_all_diffs_and_confirms_only_the_current_fork_branch_and_sha(
    cx: &mut TestAppContext,
) {
    exercise_push(cx, InterfaceLanguage::English);
}

#[gpui::test]
fn russian_push_keeps_confirmation_and_exact_destination_at_narrow_width(cx: &mut TestAppContext) {
    exercise_push(cx, InterfaceLanguage::Russian);
}

fn exercise_push(cx: &mut TestAppContext, language: InterfaceLanguage) {
    const FIRST: &str = "1111111111111111111111111111111111111111";
    const SECOND: &str = "2222222222222222222222222222222222222222";
    const THIRD: &str = "3333333333333333333333333333333333333333";
    const SECOND_BUTTON: &str = "push-commit-2222222222222222222222222222222222222222";
    const THIRD_BUTTON: &str = "push-commit-3333333333333333333333333333333333333333";

    let mut fixture = Harness::new();
    fixture
        .services
        .update_settings(|settings| settings.interface_language = language);
    crate::gpui_ui::i18n::set_language(language.resolve());
    fixture.demo.set_detail(|d| {
        d.head_repo_name_with_owner = Some("author/fork".into());
        d.head_ref_name = "feature/confirmed".into();
        d.viewer_can_push_head = true;
        d.viewer_can_push = false;
        d.maintainer_can_modify = false;
    });
    fixture.load();
    fixture.ensure_worktree().unwrap();
    let git = fixture.worktrees.clone();
    git.set_head(SECOND);
    git.set_commits(vec![
        commit(SECOND, "Follow-up"),
        commit(FIRST, "First fix"),
    ]);
    fixture.app.ui.show_push_sheet = true;
    let (root, cx, jobs, _wake) = show(cx, &mut fixture);
    if language == InterfaceLanguage::Russian {
        cx.simulate_resize(size(px(420.), px(720.)));
        assert_eq!(
            super::super::push::status_text("Reading local commits…"),
            "Загрузка локальных коммитов…"
        );
        assert_eq!(super::super::push::status_text("cannot read patch"), "cannot read patch");
    }
    drain(&root, cx, jobs);
    assert!(cx.debug_bounds("push-continue").is_none());
    root.read_with(cx, |root, _| {
        let plan = root
            .state
            .current_pr()
            .unwrap()
            .push_review
            .as_ref()
            .unwrap();
        assert!(matches!(plan.patches.get(FIRST), Some(Some(Ok(_)))));
        assert!(!plan.patches.contains_key(SECOND));
    });
    click(cx, SECOND_BUTTON);
    root.read_with(cx, |root, _| {
        let plan = root
            .state
            .current_pr()
            .unwrap()
            .push_review
            .as_ref()
            .unwrap();
        assert!(matches!(plan.patches.get(SECOND), Some(None)));
    });
    assert_eq!(git.count("push"), 0);
    drain(&root, cx, jobs);
    root.update(cx, |root, cx| {
        // The shared FakeWorktrees returns empty patches. Inject a failed response at the store boundary.
        root.state
            .current_pr_mut()
            .unwrap()
            .push_review
            .as_mut()
            .unwrap()
            .patches
            .insert(SECOND.into(), Some(Err("cannot read patch".into())));
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("push-retry").is_some());
    assert_eq!(git.count("push"), 0);

    click(cx, "push-retry");
    drain(&root, cx, jobs);
    click(cx, SECOND_BUTTON);
    drain(&root, cx, jobs);
    click(cx, "push-continue");
    draw(cx);
    assert!(cx.debug_bounds("push-confirm").is_some());
    assert_eq!(git.count("push"), 0);
    click(cx, "push-close");
    drain(&root, cx, jobs);
    root.read_with(cx, |root, _| {
        assert!(!root.state.ui.show_push_sheet);
        assert!(root.state.current_pr().unwrap().push_review.is_none());
    });
    assert_eq!(git.count("push"), 0);

    root.update(cx, |root, cx| {
        root.state.ui.show_push_sheet = true;
        cx.notify();
    });
    drain(&root, cx, jobs);
    click(cx, SECOND_BUTTON);
    drain(&root, cx, jobs);
    click(cx, "push-continue");
    git.set_head(THIRD);
    git.set_commits(vec![
        commit(THIRD, "Different local head"),
        commit(FIRST, "First fix"),
    ]);
    click(cx, "push-confirm");
    drain(&root, cx, jobs);
    assert_eq!(git.count("push"), 0);
    root.read_with(cx, |root, _| {
        assert!(matches!(&root.state.current_pr().unwrap().push_state,
        TaskState::Failed(e) if e.contains("Local HEAD changed")))
    });

    click(cx, "push-retry");
    drain(&root, cx, jobs);
    click(cx, THIRD_BUTTON);
    drain(&root, cx, jobs);
    root.read_with(cx, |root, _| {
        let plan = root
            .state
            .current_pr()
            .unwrap()
            .push_review
            .as_ref()
            .unwrap();
        assert_eq!(
            (&*plan.repository, &*plan.branch, &*plan.sha),
            ("author/fork", "feature/confirmed", THIRD)
        );
    });
    click(cx, "push-continue");
    assert_eq!(git.count("push"), 0);
    click(cx, "push-confirm");
    drain(&root, cx, jobs);
    assert_eq!(git.count("push"), 1);
    assert_eq!(
        git.count(&format!("push:author/fork:feature/confirmed:{THIRD}")),
        1
    );
    root.read_with(cx, |root, _| {
        assert!(root.state.current_pr().unwrap().push_sent)
    });
    crate::gpui_ui::i18n::set_language(Language::English);
}

#[gpui::test]
fn overview_checks_permissions_preserves_review_on_failure_and_jumps_to_lines(
    cx: &mut TestAppContext,
) {
    exercise_overview(cx, InterfaceLanguage::English);
}

#[gpui::test]
fn russian_overview_checks_keep_links_and_merge_guards(cx: &mut TestAppContext) {
    exercise_overview(cx, InterfaceLanguage::Russian);
}

#[gpui::test]
fn overview_separates_events_and_prioritizes_checks(cx: &mut TestAppContext) {
    exercise_overview_layout(cx, InterfaceLanguage::English);
}

#[gpui::test]
fn russian_overview_keeps_check_columns_and_event_links_at_400_points(cx: &mut TestAppContext) {
    exercise_overview_layout(cx, InterfaceLanguage::Russian);
}

fn exercise_overview_layout(cx: &mut TestAppContext, language: InterfaceLanguage) {
    const CI: &str = "https://example.test/ci/";
    const REVIEW: &str = "https://example.test/pr/review";
    let mut fixture = Harness::with(Opts {
        threads_every: 0,
        ..Default::default()
    });
    fixture
        .services
        .update_settings(|settings| settings.interface_language = language);
    fixture.demo.set_detail(|detail| {
        detail.body.clear();
        detail.viewer_can_push = false;
        let mut status = PRMergeStatus::new("MERGEABLE", "BLOCKED");
        status.check_state = CheckState::Pending;
        status.checks_total = 10;
        status.checks = [
            ("A success", "SUCCESS", "pass"),
            ("A preview", "SKIPPED", "skip"),
            ("A new state", "UNKNOWN", "unknown"),
            ("Z test plan", "PENDING", "wait"),
            ("Z workflow / macOS regression suite with additional feature coverage", "ACTION_REQUIRED", "fail"),
            ("A lint report", "NEUTRAL", "neutral"),
            ("Z deferred suite", "PENDING", "wait2"),
        ]
        .into_iter()
        .map(|(name, state, link)| MergeCheck {
            name: name.into(),
            app: Some("Synthetic GitHub Actions".into()),
            state: state.into(),
            url: Some(format!("{CI}{link}")),
        })
        .collect();
        detail.status = Some(status);
        let date = chrono::DateTime::from_timestamp(1_750_000_000, 0).unwrap();
        detail.conversation = Some(PRConversation {
            comments: vec![
                ConversationComment {
                    id: "human".into(),
                    author: "jamie".into(),
                    author_avatar_url: None,
                    body: "I updated the example and ran the unit tests.".into(),
                    created_at: date + chrono::Duration::minutes(2),
                    url: None,
                },
                ConversationComment {
                    id: "machine".into(),
                    author: "example-report[bot]".into(),
                    author_avatar_url: None,
                    body: concat!(
                        "<span aria-hidden=\"true\">✅</span> **The example report is ready.**\n\n",
                        "| Item | Link |\n| --- | --- |\n",
                        "| Preview | <details><summary>More about preview</summary>Additional text</details> |\n\n",
                        "The next event belongs to a different person.",
                    ).into(),
                    created_at: date,
                    url: Some("https://example.test/pr/bot".into()),
                },
            ],
            reviews: vec![ConversationReview {
                id: "review".into(),
                author: "kai".into(),
                author_avatar_url: None,
                state: "CHANGES_REQUESTED".into(),
                body: String::new(),
                submitted_at: date + chrono::Duration::minutes(1),
                url: Some(REVIEW.into()),
            }],
            ..Default::default()
        });
    });
    fixture.load();
    fixture.s().show_overview = true;
    cx.update(|app| {
        app.bind_keys([KeyBinding::new("tab", super::super::shell::NextFocus, None)]);
    });
    let opened = cx.clone();
    let (root, cx, _jobs, _wake) = show(cx, &mut fixture);
    cx.simulate_resize(size(px(400.), px(1300.)));
    draw(cx);
    assert!(cx.debug_bounds("overview-checks-partial").is_some());
    assert!(cx.debug_bounds("overview-check-row-0").is_some());
    assert!(cx.debug_bounds("overview-check-row-1").is_some());
    assert!(cx.debug_bounds("overview-check-row-2").is_none());
    let collapsed_timeline = cx.debug_bounds("overview-event-machine").unwrap();
    click(cx, "overview-conversation");
    cx.simulate_keystrokes("tab tab");
    press_enter(cx);
    root.read_with(cx, |root, _| assert!(root.overview.checks));
    draw(cx);
    cx.simulate_keystrokes("tab");
    press_enter(cx);
    assert_eq!(opened.opened_url().unwrap(), format!("{CI}fail"));

    for width in [400., 1120.] {
        cx.simulate_resize(size(px(width), px(1300.)));
        draw(cx);
        if width == 400. {
            assert!(
                cx.debug_bounds("overview-event-machine").unwrap().top() > collapsed_timeline.top()
            );
        }
        let author = cx.debug_bounds("overview-author-machine").unwrap();
        let avatar = cx.debug_bounds("avatar-machine").unwrap();
        assert_eq!(avatar.size, size(px(20.), px(20.)));
        assert!(avatar.right() < author.left());
        for id in ["avatar-pr-author", "avatar-review", "avatar-human"] {
            assert_eq!(cx.debug_bounds(id).unwrap().size, avatar.size);
        }
        assert!(author.size.width >= px(100.) && author.size.height <= px(24.), "{author:?}");
        let mut prior = None;
        let status_x = cx.debug_bounds("overview-check-status-0").unwrap().left();
        let details_x = cx.debug_bounds("overview-check-details-0").unwrap().left();
        for (row, status, details) in [
            (
                "overview-check-row-0",
                "overview-check-status-0",
                "overview-check-details-0",
            ),
            (
                "overview-check-row-1",
                "overview-check-status-1",
                "overview-check-details-1",
            ),
            (
                "overview-check-row-6",
                "overview-check-status-6",
                "overview-check-details-6",
            ),
        ] {
            let row = cx.debug_bounds(row).unwrap();
            let status = cx.debug_bounds(status).unwrap();
            let details = cx.debug_bounds(details).unwrap();
            assert_eq!(status.left(), status_x);
            assert_eq!(details.left(), details_x);
            assert!(status.right() < details.left() && details.right() <= row.right());
            assert!(row.right() <= px(width));
            if let Some(bottom) = prior {
                assert!(bottom <= row.top());
            }
            prior = Some(row.bottom());
        }
    }

    for (id, suffix) in [
        ("overview-check-details-1", "wait2"),
        ("overview-check-details-2", "wait"),
        ("overview-check-details-3", "pass"),
        ("overview-check-details-4", "neutral"),
        ("overview-check-details-5", "skip"),
        ("overview-check-details-6", "unknown"),
    ] {
        click(cx, id);
        assert_eq!(opened.opened_url().unwrap(), format!("{CI}{suffix}"));
    }
    click(cx, "overview-checks");
    root.read_with(cx, |root, _| assert!(!root.overview.checks));
    cx.simulate_resize(size(px(400.), px(1300.)));
    draw(cx);
    let bot = cx.debug_bounds("overview-event-machine").unwrap();
    let review = cx.debug_bounds("overview-event-review").unwrap();
    let human = cx.debug_bounds("overview-event-human").unwrap();
    assert_eq!(bot, collapsed_timeline);
    assert!(bot.bottom() < review.top() && review.bottom() < human.top());
    assert!(bot.size.height > review.size.height);
    assert_eq!(bot.left(), human.left());
    assert_eq!(bot.right(), human.right());
    assert!(bot.right() <= px(400.));
    click(cx, "markdown-details-More about preview");
    let expanded_bot = cx.debug_bounds("overview-event-machine").unwrap();
    assert!(expanded_bot.bottom() > bot.bottom());
    assert!(expanded_bot.bottom() < cx.debug_bounds("overview-event-review").unwrap().top());
    click(cx, "overview-event-link-review");
    assert_eq!(opened.opened_url().as_deref(), Some(REVIEW));
}

fn exercise_overview(cx: &mut TestAppContext, language: InterfaceLanguage) {
    let mut fixture = Harness::with(Opts {
        threads_every: 0,
        ..Default::default()
    });
    fixture.services.update_settings(|settings| settings.interface_language = language);
    crate::gpui_ui::i18n::set_language(language.resolve());
    fixture.demo.set_detail(|detail| {
        detail.viewer_can_push = true;
        detail.body = "A real description with a [link](https://example.test/guide).".into();
        let mut status = PRMergeStatus::new("MERGEABLE", "BLOCKED");
        status.viewer_can_merge_as_admin = Some(false);
        status.allowed_merge_methods = Some(vec![MergeMethod::Squash]);
        status.check_state = CheckState::Failure;
        status.checks_total = 3;
        status.checks = vec![
            MergeCheck {
                name: "CI".into(),
                app: Some("Build".into()),
                state: "FAILURE".into(),
                url: Some("https://example.test/ci".into()),
            },
            MergeCheck {
                name: "Optional lint".into(),
                app: None,
                state: "NEUTRAL".into(),
                url: None,
            },
        ];
        detail.status = Some(status);
    });
    fixture.load();
    let anchor = fixture.anchor(0, 3);
    let date = chrono::Utc::now();
    fixture.s().threads.insert(
        "overview-jump".into(),
        ReviewThread {
            start_line: Some(anchor.start_line - 1),
            ..ReviewThread::new(
                "overview-jump",
                anchor.path.clone(),
                Some(anchor.start_line),
                vec![ReviewComment::new(
                    "reply-1",
                    "Please inspect these lines",
                    "reviewer",
                    date,
                )],
            )
        },
    );
    fixture.s().update_review_body("Unpublished review".into());
    fixture.s().show_overview = true;
    let demo = fixture.demo.clone();
    let opened = cx.clone();
    let (root, cx, jobs, _wake) = show(cx, &mut fixture);
    if language == InterfaceLanguage::Russian {
        cx.simulate_resize(size(px(520.), px(900.)));
        assert_eq!(super::individual_check_label("FAILURE"), "Не пройдено");
    }
    draw(cx);
    assert!(cx.debug_bounds("overview-merge-start").is_none());
    assert!(cx.debug_bounds("overview-merge-bypass").is_none());
    click(cx, "overview-checks");
    root.read_with(cx, |root, _| assert!(root.overview.checks));
    click(cx, "overview-check-details-0");
    assert_eq!(
        opened.opened_url().as_deref(),
        Some("https://example.test/ci")
    );
    click(cx, "overview-checks");
    let viewport = cx.debug_bounds("overview-scroll").unwrap();
    let link = cx.debug_bounds("overview-thread-overview-jump").unwrap();
    if !viewport.contains(&link.center()) {
        root.update(cx, |root, cx| {
            let scroll = &root.overview.scroll;
            let mut offset = scroll.offset();
            offset.y += viewport.center().y - link.center().y;
            scroll.set_offset(offset);
            cx.notify();
        });
    }
    click(cx, "overview-thread-overview-jump");
    root.read_with(cx, |root, _| {
        let pr = root.state.current_pr().unwrap();
        assert!(!pr.show_overview);
        let selection = pr.selection.as_ref().unwrap().anchor();
        assert_eq!(
            (&selection.path, selection.start_line, selection.end_line),
            (&anchor.path, anchor.start_line - 1, anchor.start_line)
        );
    });

    root.update(cx, |root, cx| {
        let pr = root.state.current_pr_mut().unwrap();
        pr.show_overview = true;
        root.overview.scroll.set_offset(gpui::point(px(0.), px(0.)));
        pr.detail
            .as_mut()
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .viewer_can_merge_as_admin = Some(true);
        cx.notify();
    });
    click(cx, "overview-merge-bypass");
    root.read_with(cx, |root, _| {
        let confirmation = root.overview.confirmation.as_ref().unwrap();
        assert!(confirmation.bypass);
        assert_eq!(confirmation.method, MergeMethod::Squash);
        assert_eq!(
            confirmation.revision,
            root.state
                .current_pr()
                .unwrap()
                .detail
                .as_ref()
                .unwrap()
                .revision()
        );
    });
    click(cx, "overview-merge-cancel");
    assert!(!demo.calls().iter().any(|c| c.starts_with("merge:")));

    root.update(cx, |root, cx| {
        let status = root
            .state
            .current_pr_mut()
            .unwrap()
            .detail
            .as_mut()
            .unwrap()
            .status
            .as_mut()
            .unwrap();
        status.merge_state_status = "CLEAN".into();
        cx.notify();
    });
    click(cx, "overview-merge-start");
    let base_before = root.update(cx, |root, cx| {
        let detail = root
            .state
            .current_pr_mut()
            .unwrap()
            .detail
            .as_mut()
            .unwrap();
        let old = std::mem::replace(&mut detail.base_oid, "new-base".into());
        cx.notify();
        old
    });
    root.update(cx, |root, cx| {
        // Simulate the confirmation callback racing a refresh of the visible PR.
        let expected = root.overview.confirmation.clone().unwrap();
        let pr = root.state.current_pr_mut().unwrap();
        confirm_merge(&mut root.overview, pr, &expected);
        assert!(root.overview.operations[&pr.pr_ref]
            .lock()
            .unwrap()
            .merge_error
            .is_some());
        cx.notify();
    });
    assert!(!demo.calls().iter().any(|c| c.starts_with("merge:")));
    root.update(cx, |root, cx| {
        root.state
            .current_pr_mut()
            .unwrap()
            .detail
            .as_mut()
            .unwrap()
            .base_oid = base_before.clone();
        cx.notify();
    });
    click(cx, "overview-merge-start");
    demo.set_detail(|d| d.base_oid = "new-remote-base".into());
    click(cx, "overview-merge-confirm");
    drain(&root, cx, jobs);
    root.read_with(cx, |root, _| {
        let pr = root.state.current_pr().unwrap();
        assert_eq!(pr.review_body, "Unpublished review");
        assert_eq!(pr.detail.as_ref().unwrap().state, "OPEN");
        assert!(root.overview.operations[&pr.pr_ref]
            .lock()
            .unwrap()
            .merge_error
            .is_some());
    });
    assert!(!demo.calls().iter().any(|c| c.starts_with("merge:")));

    demo.set_detail(|d| d.base_oid = base_before.clone());
    click(cx, "overview-merge-start");
    click(cx, "overview-merge-confirm");
    drain(&root, cx, jobs);
    assert_eq!(
        demo.calls().iter().filter(|c| *c == "merge:SQUASH").count(),
        1
    );
    crate::gpui_ui::i18n::set_language(Language::English);
}

#[gpui::test]
fn overview_comment_close_and_reopen_use_the_same_store_without_publishing_review(
    cx: &mut TestAppContext,
) {
    cx.update(TextEditor::bind_keys);
    let mut fixture = Harness::with(Opts {
        threads_every: 0,
        ..Default::default()
    });
    fixture.demo.set_detail(|d| d.viewer_can_push = true);
    fixture.load();
    fixture.s().show_overview = true;
    fixture
        .s()
        .update_review_body("Keep this review draft".into());
    let demo = fixture.demo.clone();
    let base_before = fixture.s().detail.as_ref().unwrap().base_oid.clone();
    let pr_ref = fixture.s().pr_ref.clone();
    let storage = fixture.services.store.clone();
    let read_saved_draft = || {
        storage.flush_pr(&pr_ref);
        review_buddy_core::persistence::LocalStore::new(storage.root().to_path_buf())
            .load(&pr_ref)
            .conversation_comment
    };
    let (root, cx, jobs, _wake) = show(cx, &mut fixture);
    draw(cx);
    let bottom = |cx: &mut VisualTestContext| {
        root.update(cx, |root, cx| {
            root.overview.scroll.scroll_to_bottom();
            cx.notify();
        });
        draw(cx);
    };
    bottom(cx);
    click(cx, "review-text-editor");
    cx.simulate_keystrokes("f i r s t enter l i n e");
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.state.current_pr().unwrap().conversation_comment,
            "first\nline"
        );
    });
    assert_eq!(read_saved_draft(), "first\nline");
    demo.set_detail(|d| d.base_oid = "new-remote-base".into());
    bottom(cx);
    click(cx, "overview-set-closed");
    drain(&root, cx, jobs);
    assert!(!demo
        .calls()
        .iter()
        .any(|c| c == "close" || c == "addComment"));
    root.read_with(cx, |root, _| {
        let pr = root.state.current_pr().unwrap();
        assert_eq!(pr.conversation_comment, "first\nline");
        assert!(root.overview.operations[&pr.pr_ref]
            .lock()
            .unwrap()
            .comment_error
            .is_some());
    });
    demo.set_detail(|d| d.base_oid = base_before.clone());
    bottom(cx);
    click(cx, "overview-comment");
    drain(&root, cx, jobs);
    root.read_with(cx, |root, _| {
        let pr = root.state.current_pr().unwrap();
        assert!(pr.conversation_comment.is_empty());
        assert!(pr
            .detail
            .as_ref()
            .unwrap()
            .conversation
            .as_ref()
            .unwrap()
            .comments
            .iter()
            .any(|comment| comment.body == "first\nline"));
    });
    assert!(read_saved_draft().is_empty());
    bottom(cx);
    click(cx, "overview-set-closed");
    drain(&root, cx, jobs);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.state
                .current_pr()
                .unwrap()
                .detail
                .as_ref()
                .unwrap()
                .state,
            "CLOSED"
        )
    });
    bottom(cx);
    click(cx, "overview-set-closed");
    drain(&root, cx, jobs);
    root.read_with(cx, |root, _| {
        let pr = root.state.current_pr().unwrap();
        assert_eq!(pr.detail.as_ref().unwrap().state, "OPEN");
        assert_eq!(pr.review_body, "Keep this review draft");
    });
    let calls = demo.calls();
    let mutations: Vec<_> = calls
        .iter()
        .map(String::as_str)
        .filter(|c| matches!(*c, "addComment" | "close" | "reopen" | "submitReview"))
        .collect();
    assert_eq!(mutations, vec!["addComment", "close", "reopen"]);
}
