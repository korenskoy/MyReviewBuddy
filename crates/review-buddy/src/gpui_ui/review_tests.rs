use std::sync::atomic::Ordering;

use gpui::{
    size, Bounds, KeyUpEvent, Keystroke, Modifiers, Pixels, Render, TestAppContext,
    VisualTestContext,
};
use review_buddy_core::language::{InterfaceLanguage, Language};

use crate::tests::support::{Harness, Opts};

use super::*;

struct ReviewHarness {
    root: Entity<ReviewBuddyWindow>,
    blocks: Vec<InlineBlockRef>,
    palette: Option<Palette>,
    _observe: Subscription,
    _wake: async_channel::Sender<()>,
}

impl Render for ReviewHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.root.update(cx, |root, cx| {
            if root.state.ui.show_submit_review {
                render(&mut root.review, &mut root.state, window, cx)
            } else {
                let p = self.palette.unwrap_or_else(|| Palette::for_window(window));
                let store = root.state.current_pr().unwrap();
                div()
                    .bg(p.bg)
                    .text_color(p.text)
                    .children(
                        self.blocks.iter().map(|block| {
                            inline_block(&mut root.review, block, store, None, p, window, cx)
                        }),
                    )
                    .into_any_element()
            }
        })
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, app| {
        window.draw(app).clear(app);
    });
}

fn click(cx: &mut VisualTestContext, button: &'static str) {
    draw(cx);
    let bounds = cx.debug_bounds(button).unwrap_or_else(|| panic!("missing button {button}"));
    let width = cx.update(|window, _| window.viewport_size().width);
    assert!(bounds.right() <= width, "{button} overflows {width:?}: {bounds:?}");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn published_review_has_one_notice_inside_the_form(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    fixture.s().banner = Some("Approved ✓".into());
    fixture.app.ui.show_submit_review = true;
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let (_, wake) = async_channel::bounded(1);
    let (_, jobs) = crate::rt::Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(app, jobs, wake, false, window, cx)
    });
    cx.simulate_resize(size(gpui::px(1000.), gpui::px(720.)));
    draw(cx);
    assert!(cx.debug_bounds("review-published-status").is_some());
    assert!(cx.debug_bounds("pr-banner").is_none());
    root.update(cx, |root, cx| {
        root.state.current_pr_mut().unwrap().banner = Some("Couldn't update viewed state.".into());
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("pr-banner").is_some());
}

#[gpui::test]
fn adjacent_inline_threads_fit_at_both_widths_in_both_palettes(cx: &mut TestAppContext) {
    let clipboard = cx.clone();
    let mut fixture = Harness::new();
    fixture.load();
    let store = fixture.s();
    let mut open = store.threads["T0"].clone();
    open.id = "open".into();
    open.is_resolved = false;
    assert!(!suggestion_lines(store, &open).is_empty());
    let mut first = open.comments[0].clone();
    first.id = "plain".into();
    first.author = "synthetic-reviewer-with-a-long-handle".into();
    first.body = "Keep the original value here so the error message can explain the input without making the reader inspect the whole request.".into();
    first.url = Some("https://example.test/review-comment".into());
    first.viewer_did_author = false;
    let mut reply = first.clone();
    reply.id = "answer".into();
    reply.body = "Thanks, that makes sense.".into();
    reply.author = "synthetic-author".into();
    reply.url = None;
    let mut suggested = reply.clone();
    suggested.id = "proposal".into();
    suggested.body =
        "Here is a replacement.\n\n```suggestion\nlet value = original_value;\n```".into();
    suggested.is_pending = true;
    suggested.viewer_did_author = true;
    open.comments = vec![first, reply, suggested];
    store.threads.get_mut("T0").unwrap().comments[0].body =
        "A long resolved excerpt that must yield its space to the disclosure control. ".repeat(4);
    let blocks = ["T0", "open"]
        .map(|id| {
            InlineBlockRef::new(
                id,
                InlineBlockKind::ReviewThread,
                open.side,
                open.line.unwrap(),
            )
        })
        .into();
    store.threads.insert(open.id.clone(), open);
    let demo = fixture.demo.clone();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let (wrapper, cx) = cx.add_window_view(move |window, cx| {
        let (wake, idle) = async_channel::bounded(1);
        let (_, unused_jobs) = crate::rt::Spawner::inline();
        let root = cx.new(|cx| ReviewBuddyWindow::new(app, unused_jobs, idle, false, window, cx));
        let observe = cx.observe(&root, |_, _, cx| cx.notify());
        ReviewHarness {
            root,
            blocks,
            palette: None,
            _observe: observe,
            _wake: wake,
        }
    });
    let bounds = |cx: &mut VisualTestContext, id: &'static str| {
        cx.debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"))
    };
    let inside = |outer: Bounds<Pixels>, inner: Bounds<Pixels>| {
        assert!(
            inner.left() >= outer.left() && inner.right() <= outer.right(),
            "{inner:?} outside {outer:?}"
        );
        assert!(
            inner.top() >= outer.top() && inner.bottom() <= outer.bottom(),
            "{inner:?} outside {outer:?}"
        );
    };
    for dark in [false, true] {
        wrapper.update(cx, |wrapper, cx| {
            wrapper.palette = Some(Palette::new(dark));
            cx.notify();
        });
        let mut narrow_body = None;
        for width in [400., 1120.] {
            cx.simulate_resize(size(px(width), px(900.)));
            draw(cx);
            let folded = bounds(cx, "resolved-row-T0");
            let panel = bounds(cx, "review-thread-open");
            let label = bounds(cx, "resolved-label-T0");
            let avatar = bounds(cx, "avatar-plain");
            let author = bounds(cx, "review-author-plain");
            let body = bounds(cx, "review-body-plain");
            let reply_avatar = bounds(cx, "avatar-answer");
            let reply_author = bounds(cx, "review-author-answer");
            let pending = bounds(cx, "review-pending-proposal");
            let removed = bounds(cx, "suggestion-removed");
            let added = bounds(cx, "suggestion-added");

            assert_eq!(folded.left(), panel.left());
            assert_eq!(folded.right(), panel.right());
            assert!(panel.right() < px(width));
            assert_eq!(folded.size.height, px(30.));
            assert!(panel.top() - folded.bottom() >= px(8.));
            inside(folded, label);
            for content in [avatar, author, body, reply_avatar, reply_author, pending, removed, added] {
                inside(panel, content);
            }
            assert_eq!(avatar.left(), body.left());
            assert_eq!(reply_avatar.left(), avatar.left());
            assert!(avatar.right() < author.left());
            assert!(reply_avatar.right() < reply_author.left());
            assert_eq!(reply_author.left(), author.left());
            assert!(body.top() > author.bottom());
            assert!(reply_author.top() - body.bottom() >= px(8.));
            assert!(pending.bottom() < removed.top());
            assert!(added.top() + px(1.) >= removed.bottom());
            if let Some(narrow) = narrow_body {
                assert!(
                    narrow > body.size.height,
                    "comment prose did not wrap at 400 pt"
                );
            } else {
                narrow_body = Some(body.size.height);
            }
        }
    }

    click(cx, "copy-comment-link");
    assert_eq!(
        clipboard
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("https://example.test/review-comment")
    );
    cx.update(|window, cx| {
        window.blur(cx);
        window.focus_next(cx);
    });
    draw(cx);
    let calls = demo.calls();
    cx.simulate_keystrokes("enter");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    draw(cx);
    assert!(cx.debug_bounds("resolved-Hide-T0").is_some());
    assert_eq!(demo.calls(), calls);
    cx.simulate_keystrokes("space");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("space").unwrap(),
    });
    draw(cx);
    assert!(cx.debug_bounds("resolved-Show-T0").is_some());
    assert_eq!(demo.calls(), calls);
}

#[gpui::test]
fn resolved_thread_folds_in_place_and_reopens_from_overview(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    fixture.app.ui.show_sidebar = false;
    assert!(fixture.s().threads["T0"].is_resolved);
    fixture.s().scroll_to_file(0);
    let version = fixture.s().layout_version;
    let demo = fixture.demo.clone();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let state = std::mem::replace(&mut fixture.app, spare);
    let (_wake, idle) = async_channel::bounded(1);
    let (_, unused_jobs) = crate::rt::Spawner::inline();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        ReviewBuddyWindow::new(state, unused_jobs, idle, false, window, cx)
    });
    draw(cx);
    assert_eq!(
        cx.debug_bounds("resolved-row-T0").unwrap().size.height,
        gpui::px(30.)
    );
    assert!(cx.debug_bounds("reply").is_none());
    click(cx, "resolved-Show-T0");
    draw(cx);
    assert!(cx.debug_bounds("reply").is_some());
    root.read_with(cx, |root, _| {
        assert_eq!(root.state.current_pr().unwrap().layout_version, version);
    });

    click(cx, "reply");
    root.update(cx, |root, cx| {
        let store = root.state.current_pr_mut().unwrap();
        let id = store.composer_for_reply("T0").unwrap().id.clone();
        store.update_composer(&id, "Keep this draft".into());
        cx.notify();
    });
    click(cx, "resolved-Hide-T0");
    draw(cx);
    root.read_with(cx, |root, _| {
        assert!(!root.review.expanded_resolved.contains("T0"));
        let store = root.state.current_pr().unwrap();
        assert_eq!(store.composer_for_reply("T0").unwrap().text, "Keep this draft");
    });

    for outdated in [false, true] {
        root.update(cx, |root, cx| {
            let store = root.state.current_pr_mut().unwrap();
            if outdated {
                let thread = store.threads.get_mut("T0").unwrap();
                thread.is_outdated = true;
                thread.original_line = thread.line.take();
                store.rebuild_layout(true);
            }
            store.show_overview = true;
            cx.notify();
        });
        click(cx, "overview-thread-T0");
        draw(cx);
        root.read_with(cx, |root, _| {
            let store = root.state.current_pr().unwrap();
            assert!(!store.show_overview);
            assert!(root.review.expanded_resolved.contains("T0"));
            assert_eq!(store.focused_thread_id.as_deref(), Some("T0"));
        });
        click(cx, "resolved-Hide-T0");
        root.read_with(cx, |root, _| {
            assert!(!root.review.expanded_resolved.contains("T0"));
            assert!(root.state.current_pr().unwrap().focused_thread_id.is_none());
        });
    }

    click(cx, "resolved-Show-T0");
    click(cx, "cancel-composer");
    click(cx, "resolve");
    root.read_with(cx, |root, _| {
        assert!(!root.state.current_pr().unwrap().threads["T0"].is_resolved);
    });
    assert!(demo.calls().iter().any(|call| call == "setResolved:false"));
}

#[gpui::test]
fn review_widgets_save_rejected_drafts_and_control_github_mutations(cx: &mut TestAppContext) {
    exercise_review_widgets(
        cx,
        InterfaceLanguage::English,
        "Cancel",
        "Discard pending review",
    );
}

#[gpui::test]
fn russian_review_widgets_fit_and_keep_the_same_mutation_guards(cx: &mut TestAppContext) {
    exercise_review_widgets(
        cx,
        InterfaceLanguage::Russian,
        "Отмена",
        "Удалить черновик ревью",
    );
}

fn exercise_review_widgets(
    cx: &mut TestAppContext,
    language: InterfaceLanguage,
    cancel_prompt: &str,
    discard_prompt: &str,
) {
    cx.update(TextEditor::bind_keys);
    let prompts = cx.clone();
    let mut fixture = Harness::with(Opts { flaky: true, ..Default::default() });
    fixture
        .services
        .update_settings(|settings| settings.interface_language = language);
    crate::gpui_ui::i18n::set_language(language.resolve());
    fixture.load();
    let path = fixture.path(0);
    let deletion = fixture.s().files()[0]
        .lines
        .iter()
        .find(|line| line.kind == review_buddy_core::LineKind::Deletion)
        .unwrap()
        .old_line;
    let anchor = CodeAnchor::new(path, DiffSide::Left, i64::from(deletion), i64::from(deletion));
    fixture.s().start_comment(Some(anchor.clone()), "first", None);
    let id = fixture.s().composers.keys().next().unwrap().clone();
    let block =
        InlineBlockRef::new(id.clone(), InlineBlockKind::Composer, anchor.side, anchor.end_line);
    let flaky = fixture.flaky.clone().unwrap();
    let demo = fixture.demo.clone();
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let jobs = &fixture.rx;
    let (wrapper, cx) = cx.add_window_view(move |window, cx| {
        let (wake, idle) = async_channel::bounded(1);
        let (_, unused_jobs) = crate::rt::Spawner::inline();
        let root = cx.new(|cx| ReviewBuddyWindow::new(app, unused_jobs, idle, false, window, cx));
        let observe = cx.observe(&root, |_, _, cx| cx.notify());
        ReviewHarness {
            root,
            blocks: vec![block],
            palette: None,
            _observe: observe,
            _wake: wake,
        }
    });
    if language == InterfaceLanguage::Russian {
        cx.simulate_resize(size(px(400.), px(900.)));
        assert!(review_counts(1, 2).contains("1 комментарий. Вне ревью · 2 локальных черновика."));
        assert!(review_counts(11, 5).contains("11 комментариев. Вне ревью · 5 локальных черновиков."));
        assert_eq!(
            review_message("Couldn't discard review: raw error"),
            "Не удалось удалить ревью. raw error"
        );
    } else {
        assert_eq!(review_counts(1, 2), "1 pending on GitHub · 2 local drafts not included");
    }
    let root = wrapper.read_with(cx, |wrapper, _| wrapper.root.clone());
    let drain = |cx: &mut VisualTestContext| {
        root.update(cx, |root, cx| {
            while let Ok(job) = jobs.try_recv() {
                job(&mut root.state);
            }
            cx.notify();
        });
        cx.run_until_parked();
    };
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    cx.simulate_keystrokes("enter s e c o n d");
    let with_newline = "first\nsecond";
    root.read_with(cx, |root, _| {
        assert_eq!(root.state.current_pr().unwrap().composers[&id].text, with_newline);
    });
    click(cx, "insert-suggestion");
    let with_suggestion = root.read_with(cx, |root, _| {
        let draft = &root.state.current_pr().unwrap().composers[&id];
        let expected =
            format!("{with_newline}\n{}", MarkdownParser::suggestion_template(&draft.anchor_lines));
        assert_eq!(draft.text, expected);
        expected
    });
    flaky.fail_review_comment.store(true, Ordering::SeqCst);
    click(cx, "submit-composer");
    drain(cx);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(store.composers[&id].text, with_suggestion);
        assert!(store.composers[&id].error.as_ref().unwrap().contains("adding thread failed"));
        assert!(store.pending_review_id.is_some());
    });
    assert_eq!(demo.calls().iter().filter(|call| *call == "startReview").count(), 1);
    flaky.fail_review_comment.store(false, Ordering::SeqCst);
    click(cx, "review-text-editor");
    draw(cx);
    let submit_key = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
    cx.simulate_keystrokes(submit_key);
    drain(cx);
    let thread_id = root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert!(!store.composers.contains_key(&id));
        let thread = store
            .threads
            .values()
            .find(|thread| {
                thread.path == anchor.path
                    && thread.side == anchor.side
                    && thread.line == Some(anchor.end_line)
                    && thread.comments.iter().any(|c| c.body == with_suggestion && c.is_pending)
            })
            .unwrap();
        let expected = store.lines_for(&anchor);
        assert!(!expected.is_empty());
        assert_eq!(suggestion_lines(store, thread), expected);
        let mut outdated = thread.clone();
        outdated.is_outdated = true;
        assert!(suggestion_lines(store, &outdated).is_empty());
        thread.id.clone()
    });
    wrapper.update(cx, |wrapper, cx| {
        wrapper.blocks[0] = InlineBlockRef::new(
            thread_id,
            InlineBlockKind::ReviewThread,
            anchor.side,
            anchor.end_line,
        );
        cx.notify();
    });
    draw(cx);
    let removed = cx.debug_bounds("suggestion-removed").unwrap();
    let added = cx.debug_bounds("suggestion-added").unwrap();
    assert!(added.top() > removed.top());
    assert!(added.top() + gpui::px(1.) >= removed.bottom(), "removed {removed:?}, added {added:?}");
    click(cx, "edit-comment");
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(store.composers.values().next().unwrap().text, with_suggestion);
    });
    click(cx, "cancel-composer");
    root.update(cx, |root, cx| {
        root.state
            .current_pr_mut()
            .unwrap()
            .update_review_body("Summary stays until published".into());
        root.state.ui.show_submit_review = true;
        cx.notify();
    });
    click(cx, "discard-review");
    prompts.simulate_prompt_answer(cancel_prompt);
    cx.run_until_parked();
    drain(cx);
    assert!(!demo.calls().iter().any(|call| call == "deleteReview"));
    root.read_with(cx, |root, _| {
        assert_eq!(root.state.current_pr().unwrap().pending_comment_count(), 1)
    });

    click(cx, "APPROVE");
    root.read_with(cx, |root, _| {
        assert_eq!(root.state.current_pr().unwrap().review_event, Some(ReviewEvent::Approve))
    });
    click(cx, "submit-review");
    drain(cx);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert!(
            store.review_body.is_empty(),
            "state: {:?}, calls: {:?}",
            store.submit_state,
            demo.calls()
        );
        assert_eq!(store.banner.as_deref(), Some("Approved ✓"));
    });
    assert!(demo.calls().iter().any(|call| call == "submitReview:APPROVE"));
    draw(cx);
    assert!(cx.debug_bounds("review-published-status").is_some());

    let open_draft = |cx: &mut VisualTestContext, text: &str| {
        let id = root.update(cx, |root, cx| {
            root.state.ui.show_submit_review = false;
            let store = root.state.current_pr_mut().unwrap();
            store.start_comment(Some(anchor.clone()), text, None);
            cx.notify();
            store.composers.keys().next().unwrap().clone()
        });
        wrapper.update(cx, |wrapper, cx| {
            wrapper.blocks[0] =
                InlineBlockRef::new(id, InlineBlockKind::Composer, anchor.side, anchor.end_line);
            cx.notify();
        });
    };
    open_draft(cx, "Public immediately");
    click(cx, "publish-single");
    drain(cx);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert!(store.pending_review_id.is_none());
        assert!(store
            .threads
            .values()
            .flat_map(|t| &t.comments)
            .any(|c| c.body == "Public immediately" && !c.is_pending));
    });

    open_draft(cx, "To be discarded");
    click(cx, "submit-composer");
    drain(cx);
    root.update(cx, |root, cx| {
        root.state.current_pr_mut().unwrap().update_review_body("Keep local summary".into());
        root.state.ui.show_submit_review = true;
        cx.notify();
    });
    click(cx, "discard-review");
    prompts.simulate_prompt_answer(discard_prompt);
    cx.run_until_parked();
    drain(cx);
    root.read_with(cx, |root, _| {
        let store = root.state.current_pr().unwrap();
        assert_eq!(store.pending_comment_count(), 0);
        assert_eq!(store.review_body, "Keep local summary");
    });
    assert!(demo.calls().iter().any(|call| call == "deleteReview"));
    crate::gpui_ui::i18n::set_language(Language::English);
}
