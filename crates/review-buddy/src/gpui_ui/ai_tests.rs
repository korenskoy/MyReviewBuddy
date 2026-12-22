use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};

use gpui::{
    div, point, prelude::*, px, size, AppContext, Context, Entity, KeyBinding, Modifiers, Render,
    ScrollDelta, ScrollEvent, Subscription, TestAppContext, TouchPhase, VisualTestContext,
    Window,
};
use review_buddy_core::{
    ai::{
        Action, Cancellation, ContentBlock, Effort, Event, Model, OutputSink, Profile, Provider,
        ProviderAdapter, ProviderError, RunRequest, RunResult, Session, ToolResult,
    },
    persistence::AppSettings,
    support::synthetic::SyntheticDiff,
    AISummary, DiffSide, FindingState, FixStatus, ReadingItem, Risk,
};
use serde_json::json;

use crate::{
    app::AppState,
    gpui_ui::{
        controls::{self, ButtonKind, Palette},
        discuss,
        shell::{Dismiss, ReviewBuddyWindow},
        text_editor::TextEditor,
    },
    pr_store::{OwnerFilter, PRStore, TaskState},
    rt::Spawner,
    tests::support::{commit, first_addition, Harness, Opts, TEST_SHAPE},
};

use super::{
    profiles::{col, command, row},
    render,
};

struct Scene {
    root: Entity<ReviewBuddyWindow>,
    _observe: Subscription,
    _wake: async_channel::Sender<()>,
}

impl Render for Scene {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.root.update(cx, |root, cx| {
            let tools = row()
                .child(command(
                    "fixture-summary",
                    "Summary",
                    ButtonKind::Normal,
                    Palette::for_window(w),
                    cx,
                    |root, _, _| {
                        root.ai.show(Action::Summary);
                    },
                ))
                .child(command(
                    "fixture-pre-review",
                    "Pre-review",
                    ButtonKind::Normal,
                    Palette::for_window(w),
                    cx,
                    |root, _, _| {
                        root.ai.show(Action::PreReview);
                    },
                ))
                .child(command(
                    "fixture-discuss-selection",
                    "Discuss selection",
                    ButtonKind::Normal,
                    Palette::for_window(w),
                    cx,
                    |root, _, _| {
                        assert!(discuss::start_selected(&mut root.state).is_some());
                    },
                ));
            let body = if root.ai.selected().is_some() {
                render(&mut root.ai, &mut root.state, px(780.), w, cx)
            } else if root.state.ui.show_discuss_panel {
                div()
                    .flex_1()
                    .min_h_0()
                    .w(px(530.))
                    .child(discuss::render(&mut root.discuss, &mut root.state, w, cx))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            col().size_full().child(tools).child(body)
        })
    }
}

fn mount<'a>(
    fixture: &mut Harness,
    cx: &'a mut TestAppContext,
) -> (Entity<ReviewBuddyWindow>, &'a mut VisualTestContext) {
    cx.update(|app| {
        TextEditor::bind_keys(app);
        controls::bind_keys(app);
        app.bind_keys([KeyBinding::new("escape", Dismiss, None)]);
    });
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let (scene, cx) = cx.add_window_view(move |w, cx| {
        let (wake, idle) = async_channel::bounded(1);
        let (_, unused_jobs) = Spawner::inline();
        let root = cx.new(|cx| ReviewBuddyWindow::new(app, unused_jobs, idle, false, w, cx));
        let observe = cx.observe(&root, |_, _, cx| cx.notify());
        Scene {
            root,
            _observe: observe,
            _wake: wake,
        }
    });
    cx.simulate_resize(size(px(1080.), px(900.)));
    let root = scene.read_with(cx, |s, _| s.root.clone());
    (root, cx)
}

fn mount_shell<'a>(
    fixture: &mut Harness,
    cx: &'a mut TestAppContext,
) -> (Entity<ReviewBuddyWindow>, &'a mut VisualTestContext) {
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    cx.add_window_view(move |w, cx| {
        let (_, idle) = async_channel::bounded(1);
        let (_, unused_jobs) = Spawner::inline();
        ReviewBuddyWindow::new(app, unused_jobs, idle, false, w, cx)
    })
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|w, app| {
        w.refresh();
        w.draw(app).clear(app);
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    draw(cx);
    let target = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("Missing control {id}"));
    cx.simulate_mouse_move(target.center(), None, Modifiers::none());
    cx.simulate_click(target.center(), Modifiers::none());
    cx.run_until_parked();
}

fn drain(root: &Entity<ReviewBuddyWindow>, h: &Harness, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        while let Ok(job) = h.rx.try_recv() {
            job(&mut root.state);
        }
        cx.notify();
    });
    cx.run_until_parked();
}

fn edit_pr<R>(
    root: &Entity<ReviewBuddyWindow>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut PRStore) -> R,
) -> R {
    root.update(cx, |root, cx| {
        let r = f(root.state.current_pr_mut().unwrap());
        cx.notify();
        r
    })
}

fn inspect_pr<R>(
    root: &Entity<ReviewBuddyWindow>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&PRStore) -> R,
) -> R {
    root.read_with(cx, |root, _| f(root.state.current_pr().unwrap()))
}

fn selector(base: &str, id: &str) -> &'static str {
    Box::leak(format!("{base}{id}").into_boxed_str())
}

#[derive(Default)]
struct CatalogAdapter {
    runs: Mutex<Vec<(Profile, PathBuf, String)>>,
}

const ZEN_MODEL: &str = "opencode/fixture-provider-model-with-a-long-catalog-id";
const GO_MODEL: &str = "opencode-go/fixture-provider-model-with-a-long-catalog-id";

impl ProviderAdapter for CatalogAdapter {
    fn catalog(&self, _: &Path) -> Result<Vec<Model>, ProviderError> {
        Ok([ZEN_MODEL, GO_MODEL]
            .into_iter()
            .map(|id| Model {
                id: id.into(),
                label: "Fixture model".into(),
                effort: Effort::Levels(vec!["high".into()]),
            })
            .chain((0..30).map(|i| Model {
                id: format!("opencode/extra-{i}"),
                label: String::new(),
                effort: Effort::Fixed,
            }))
            .collect())
    }

    fn supports(&self, _: Action) -> Result<(), ProviderError> {
        Ok(())
    }

    fn session(&self, _: RunRequest, _: OutputSink) -> Result<Box<dyn Session>, ProviderError> {
        panic!("Summary must not start a session")
    }

    fn run(
        &self,
        request: RunRequest,
        prompt: &str,
        _: &Cancellation,
    ) -> Result<RunResult, ProviderError> {
        assert_eq!(request.action, Action::Summary);
        self.runs
            .lock()
            .unwrap()
            .push((request.profile, request.cwd, prompt.to_owned()));
        Ok(RunResult {
            structured_output: Some(json!({
                "summary": "Fixture summary",
                "readingOrder": [{"path":"Sources/Module0/Feature1/File1.swift", "reason":"Read it first"}],
                "risks":[{"description":"Watch the first change"}]
            })),
            ..Default::default()
        })
    }
}

#[gpui::test]
fn model_caption_fits_in_the_inline_summary(cx: &mut TestAppContext) {
    let mut fixture = Harness::with_adapters(Opts::default(), |services| {
        services
            .adapters
            .insert(Provider::OpenCode, Arc::new(CatalogAdapter::default()));
    });
    fixture.load();
    let (root, cx) = mount_shell(&mut fixture, cx);
    root.update(cx, |root, cx| {
        root.state.ui.show_sidebar = false;
        root.ai.show(Action::Summary);
        root.ai.summary_profile_open = true;
        cx.notify();
    });

    for (width, height) in [(900., 740.), (660., 650.)] {
        cx.simulate_resize(size(px(width), px(height)));
        for (model, max_height) in [("opencode/subq-savant-1.4-free", 46.), (GO_MODEL, 100.)] {
            edit_pr(&root, cx, |store| {
                store.ai_overrides.insert(
                    Action::Summary,
                    Profile {
                        provider: Provider::OpenCode,
                        model: Some(model.into()),
                        effort: None,
                    }.into(),
                );
            });
            draw(cx);
            let trigger = cx.debug_bounds("ai-model").unwrap();
            let caption = cx.debug_bounds("ai-model-value").unwrap();
            let effort = cx.debug_bounds("ai-effort").unwrap();
            assert!(
                caption.left() - trigger.left() <= px(11.),
                "{model}: {caption:?}"
            );
            assert!(
                caption.size.width >= trigger.size.width - px(36.),
                "{model}: {caption:?}"
            );
            assert!(
                caption.bottom() <= trigger.bottom(),
                "{caption:?} outside {trigger:?}"
            );
            assert!(
                trigger.bottom() < effort.top(),
                "{trigger:?} overlaps {effort:?}"
            );
            assert!(
                trigger.size.height <= px(max_height),
                "{model}: {trigger:?}"
            );
        }
    }
}

#[gpui::test]
fn settings_manage_named_profiles_and_assign_defaults(cx: &mut TestAppContext) {
    cx.update(controls::bind_keys);
    let mut fixture = Harness::new();
    fixture.load();
    let (root, cx) = mount_shell(&mut fixture, cx);
    cx.simulate_resize(size(px(1080.), px(1180.)));
    root.update(cx, |root, cx| {
        root.state.ui.show_settings = true;
        cx.notify();
    });
    click(cx, "AI");
    let rename = |cx: &mut VisualTestContext, name: &str| {
        click(cx, "ai-profile-name");
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input(name);
        click(cx, "ai-save-profile-name");
    };
    click(cx, "ai-add-profile");
    rename(cx, "Daily");
    click(cx, "ai-add-profile");
    rename(cx, "OpenCode Go");
    click(cx, "saved-profile-editor-provider");
    click(cx, "saved-profile-editor-provider-option-2");
    click(cx, "default-profile");
    click(cx, "default-profile-option-0");
    click(cx, "action-profile-Summary");
    click(cx, "action-profile-Summary-option-2");

    fixture.services.flush_settings().unwrap();
    let settings = fixture.services.store.load_settings();
    assert_eq!(
        settings
            .ai_profiles
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Daily", "OpenCode Go"]
    );
    assert_eq!(settings.global_ai_profile().provider, Provider::Claude);
    assert_eq!(
        settings.profile(Action::Summary, None).provider,
        Provider::OpenCode
    );
    click(cx, "ai-remove-profile");
    let settings = fixture.services.settings();
    assert_eq!(settings.ai_profiles.len(), 1);
    assert_eq!(
        settings.profile(Action::Summary, None).provider,
        Provider::OpenCode
    );
}

#[gpui::test]
fn named_profile_selectors_apply_to_all_actions_and_snapshot_a_run(cx: &mut TestAppContext) {
    let adapter = Arc::new(CatalogAdapter::default());
    let mut settings = AppSettings::default();
    let go = Profile {
        provider: Provider::OpenCode,
        model: Some(GO_MODEL.into()),
        effort: Some("high".into()),
    };
    settings.add_ai_profile("OpenCode Go".into(), go.clone());
    settings.add_ai_profile("Daily".into(), Profile::default());
    let mut fixture = Harness::with_adapters(
        Opts {
            settings,
            ..Default::default()
        },
        |services| {
            services
                .adapters
                .insert(Provider::OpenCode, adapter.clone());
        },
    );
    fixture.load();
    fixture.ensure_worktree().unwrap();
    let (root, cx) = mount(&mut fixture, cx);
    let choose_go = |cx: &mut VisualTestContext| {
        click(cx, "ai-saved-profile");
        click(cx, "ai-saved-profile-option-1");
    };
    click(cx, "fixture-summary");
    click(cx, "ai-profile");
    choose_go(cx);
    click(cx, "ai-run");
    drain(&root, &fixture, cx);
    assert_eq!(adapter.runs.lock().unwrap()[0].0, go);

    click(cx, "fixture-pre-review");
    click(cx, "ai-profile");
    choose_go(cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.ai_profile(Action::PreReview), go)
    });

    root.update(cx, |root, cx| {
        root.ai.close();
        cx.notify();
    });
    edit_pr(&root, cx, |store| {
        let line = first_addition(store, 0);
        store.select(0, DiffSide::Right, line, false, None);
    });
    click(cx, "fixture-discuss-selection");
    click(cx, "discuss-profile-discuss");
    for (selector, action) in [
        ("discuss-profile-select-discuss", Action::Discuss),
        ("discuss-profile-draft", Action::DraftComment),
        ("discuss-profile-fix", Action::Fix),
    ] {
        click(cx, selector);
        choose_go(cx);
        inspect_pr(&root, cx, |store| {
            let id = store.active_discuss_id.as_ref().unwrap();
            assert_eq!(store.controllers[id].profile(store, action), go);
        });
    }
}

#[gpui::test]
fn ai_widgets_run_cancel_switch_profiles_and_handle_findings(cx: &mut TestAppContext) {
    let adapter = Arc::new(CatalogAdapter::default());
    let mut fixture = Harness::with_adapters(Opts::default(), |services| {
        services
            .adapters
            .insert(Provider::OpenCode, adapter.clone());
    });
    fixture.load();
    fixture.ensure_worktree().unwrap();
    let path = fixture.path(1);
    let line = first_addition(fixture.s(), 1);
    fixture.act(|store| store.request_codeowners());
    fixture.s().set_owner_filter(Some(OwnerFilter::Unowned));
    assert!(fixture.s().options.hidden_files.contains(&1));
    let original_head = fixture.s().detail.as_ref().unwrap().head_oid.clone();
    let (root, cx) = mount(&mut fixture, cx);
    click(cx, "fixture-summary");
    click(cx, "ai-profile");
    click(cx, "ai-profile-override");
    click(cx, "ai-provider");
    click(cx, "ai-provider-option-2");
    for _ in 0..100 {
        draw(cx);
        if cx.debug_bounds("ai-model").is_some() && cx.debug_bounds("ai-refresh-catalog").is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let effort_bounds = cx.debug_bounds("ai-effort").unwrap();
    let before = cx.debug_bounds("ai-model").unwrap();
    assert!(cx.debug_bounds("ai-model-option-0").is_none());
    click(cx, "ai-model");
    draw(cx);
    let after = cx.debug_bounds("ai-model").unwrap();
    assert_eq!(after.size, before.size);
    let gap = cx.debug_bounds("ai-effort").unwrap().top() - after.bottom();
    assert!((gap - (effort_bounds.top() - before.bottom())).abs() <= px(1.));
    let filter = cx.debug_bounds("ai-model-filter").unwrap();
    let results = cx.debug_bounds("ai-model-results").unwrap();
    assert!(filter.bottom() <= results.top());
    assert!(results.size.height >= px(270.));
    click(cx, "ai-model-option-1");
    draw(cx);
    root.read_with(cx, |root, _| {
        assert_eq!(root.ai.profile_choices.captions["ai-model"], ZEN_MODEL);
    });
    assert!(cx.debug_bounds("ai-model").unwrap().size.height > px(28.));
    click(cx, "ai-model");
    draw(cx);
    let filter = cx.debug_bounds("ai-model-filter").unwrap();
    let results = cx.debug_bounds("ai-model-results").unwrap();
    let first_option = cx.debug_bounds("ai-model-option-0").unwrap();
    let position = results.center();
    cx.simulate_mouse_move(position, None, Modifiers::none());
    cx.simulate_event(ScrollEvent {
        source: gpui::ScrollSource::Pointer,
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-160.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    draw(cx);
    assert_eq!(cx.debug_bounds("ai-model-filter"), Some(filter));
    assert!(cx
        .debug_bounds("ai-model-option-0")
        .is_none_or(|option| option.top() < first_option.top()));
    cx.simulate_input("not-a-model");
    draw(cx);
    assert!(cx.debug_bounds("ai-model-no-matches").is_some());
    cx.simulate_keystrokes("enter");
    root.read_with(cx, |root, _| {
        assert!(root.ai.profile_choices.is_open());
        assert_eq!(root.ai.profile_choices.captions["ai-model"], ZEN_MODEL);
    });
    cx.simulate_keystrokes("escape");
    root.read_with(cx, |root, _| assert!(!root.ai.profile_choices.is_open()));
    click(cx, "ai-model");
    draw(cx);
    cx.simulate_input("  OPENCODE-GO/  ");
    draw(cx);
    let bounds = cx.debug_bounds("ai-model-results").unwrap();
    assert!(bounds.size.height < px(100.));
    cx.simulate_keystrokes("down enter");
    draw(cx);
    root.read_with(cx, |root, _| {
        assert_eq!(root.ai.profile_choices.captions["ai-model"], GO_MODEL);
    });
    click(cx, "ai-effort");
    click(cx, "ai-effort-option-1");
    click(cx, "ai-profile");
    click(cx, "ai-run");
    click(cx, "ai-cancel");
    inspect_pr(&root, cx, |store| {
        assert!(store.ai_cancellations[&Action::Summary].is_cancelled());
        assert!(
            matches!(&store.summary_state, TaskState::Running(status) if status == "Cancelling…")
        );
    });
    drain(&root, &fixture, cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.summary_state, TaskState::Cancelled);
        assert!(store.summary.is_none());
    });

    click(cx, "ai-run");
    edit_pr(&root, cx, |store| {
        store.detail.as_mut().unwrap().head_oid = "newer".into()
    });
    drain(&root, &fixture, cx);
    inspect_pr(&root, cx, |store| assert!(store.summary.is_none()));
    edit_pr(&root, cx, |store| {
        store.detail.as_mut().unwrap().head_oid = original_head.clone()
    });
    click(cx, "ai-run");
    drain(&root, &fixture, cx);
    inspect_pr(&root, cx, |store| {
        let result = store.summary.as_ref().unwrap();
        assert_eq!(result.summary, "Fixture summary");
        assert_eq!(
            result.run.as_ref().unwrap().key.profile,
            Profile {
                provider: Provider::OpenCode,
                model: Some(GO_MODEL.into()),
                effort: Some("high".into())
            }
        );
    });
    let canonical = SyntheticDiff::make(TEST_SHAPE);
    for (_, cwd, prompt) in adapter.runs.lock().unwrap().iter() {
        assert_eq!(cwd, &fixture.worktrees.dir);
        assert_eq!(
            prompt
                .split_once("<pr_diff>\n")
                .unwrap()
                .1
                .strip_suffix("\n</pr_diff>")
                .unwrap(),
            canonical
        );
    }
    draw(cx);
    assert!(cx.debug_bounds("ai-order-0").is_none());
    inspect_pr(&root, cx, |store| {
        assert!(store.owner_filter.is_some());
    });

    click(cx, "fixture-pre-review");
    fixture
        .one_shot
        .set_error(Some("rate limited, private-debug-data"));
    click(cx, "ai-run");
    drain(&root, &fixture, cx);
    click(cx, "ai-copy-error");
    let copied = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(copied.contains("Rate limit") && !copied.contains("private-debug-data"));
    fixture.one_shot.set_error(None);
    let findings = ["Accept me", "Discuss me", "Dismiss me"].map(|title| {
        json!({
            "path":path, "side":"RIGHT", "startLine":line, "endLine":line,
            "title":title, "body":"Check this line", "severity":"high", "suggestion":null
        })
    });
    fixture
        .one_shot
        .set_structured(&json!({"findings": findings}).to_string());
    click(cx, "ai-run");
    drain(&root, &fixture, cx);
    let id = |cx: &mut VisualTestContext, title| {
        inspect_pr(&root, cx, |s| {
            s.findings
                .values()
                .find(|f| f.title == title)
                .unwrap()
                .id
                .clone()
        })
    };
    let accept_id = id(cx, "Accept me");
    let dismiss_id = id(cx, "Dismiss me");
    let discuss_id = id(cx, "Discuss me");
    let accept = selector("ai-accept-", &accept_id);
    edit_pr(&root, cx, |store| {
        store.detail.as_mut().unwrap().head_oid = "stale".into()
    });
    draw(cx);
    inspect_pr(&root, cx, |store| {
        assert!(store.findings_are_outdated());
        assert!(store.composers.is_empty());
    });
    edit_pr(&root, cx, |store| {
        store.detail.as_mut().unwrap().head_oid = original_head.clone()
    });
    click(cx, selector("ai-dismiss-", &dismiss_id));
    edit_pr(&root, cx, |store| store.pending_scroll = None);
    click(cx, selector("ai-jump-", &accept_id));
    inspect_pr(&root, cx, |s| assert!(s.pending_scroll.is_some()));
    click(cx, "fixture-pre-review");
    click(cx, accept);
    inspect_pr(&root, cx, |s| {
        let draft = s.composers.values().next().unwrap();
        assert_eq!(draft.revision.as_ref().unwrap().head_oid, original_head);
        assert_eq!(draft.anchor().unwrap().path, path);
    });
    click(cx, "fixture-pre-review");
    click(cx, selector("ai-discuss-", &discuss_id));
    inspect_pr(&root, cx, |s| {
        assert!(s.controllers[s.active_discuss_id.as_ref().unwrap()]
            .input
            .contains("Discuss me"));
        assert_eq!(
            s.findings
                .values()
                .filter(|f| f.state == FindingState::Dismissed)
                .count(),
            1
        );
    });
    assert!(!fixture
        .demo
        .calls()
        .iter()
        .any(|call| call == "startReview"));
}

#[gpui::test]
fn shell_summary_keeps_live_diff_filters_and_keyboard_focus(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    fixture.ensure_worktree().unwrap();
    let hidden = fixture.path(1);
    let order_path = fixture.path(2);
    let risk_path = fixture.path(3);
    // Exclude the first link by CODEOWNERS and keep several files searchable.
    fixture
        .demo
        .set_codeowners(Ok(Some(format!("/{hidden} @demo/team"))));
    fixture.act(|store| store.request_codeowners());
    fixture.s().set_owner_filter(Some(OwnerFilter::Unowned));
    fixture.s().file_filter = "Feature".into();
    assert!(fixture.s().options.hidden_files.contains(&1));
    fixture.s().detail.as_mut().unwrap().body = "Long description.\n\n".repeat(150);
    fixture.s().summary = Some(AISummary {
        summary: "Saved summary preview. ".repeat(20),
        reading_order: vec![
            ReadingItem {
                path: hidden,
                reason: String::new(),
            },
            ReadingItem {
                path: order_path,
                reason: String::new(),
            },
        ],
        risks: vec![Risk {
            path: Some(risk_path),
            description: "Risk description".into(),
        }],
        // A saved result without a matching RunStamp is stale, but remains readable.
        head_sha: None,
        run: None,
        created_at: None,
    });

    cx.update(|app| {
        app.bind_keys([
            gpui::KeyBinding::new("tab", crate::gpui_ui::shell::NextFocus, None),
            gpui::KeyBinding::new("shift-tab", crate::gpui_ui::shell::PreviousFocus, None),
        ]);
    });
    let (root, cx) = mount_shell(&mut fixture, cx);
    cx.simulate_resize(size(px(1080.), px(900.)));
    edit_pr(&root, cx, |store| store.wants_focus = true);
    draw(cx);
    let diff_focus = cx.update(|w, app| w.focused(app)).unwrap();
    let original_diff = cx.debug_bounds("diff-pane").unwrap();
    let original_tree = cx.debug_bounds("files-tree").unwrap();
    assert!(cx.debug_bounds("ai-panel").is_none());
    assert!(fixture.one_shot.configs().is_empty());

    let description_button = cx.debug_bounds("pr-description").unwrap();
    let summary_button = cx.debug_bounds("ai-summary-tab").unwrap();
    click(cx, "pr-description");
    click(cx, "ai-summary-tab");
    draw(cx);
    assert_eq!(cx.debug_bounds("pr-description"), Some(description_button));
    assert_eq!(cx.debug_bounds("ai-summary-tab"), Some(summary_button));
    let diff = cx.debug_bounds("diff-pane").unwrap();
    assert!(diff.size.height > original_diff.size.height / 2.);
    assert!(diff.origin.y > original_diff.origin.y);
    assert_eq!(cx.debug_bounds("files-tree").unwrap(), original_tree);
    assert!(cx.debug_bounds("pr-description-body").unwrap().size.height <= px(180.));
    assert!(cx.debug_bounds("ai-panel").unwrap().size.height <= px(180.));
    assert!(cx.debug_bounds("ai-summary-outdated").is_some());
    assert!(cx.debug_bounds("ai-summary-more").is_some());
    assert!(cx.debug_bounds("ai-order-0").is_none());
    assert!(fixture.one_shot.configs().is_empty());

    click(cx, "pr-description");
    click(cx, "ai-summary-more");
    assert!(root.read_with(cx, |root, _| root.ai.summary_expanded));
    click(cx, "ai-summary-more");
    assert!(!root.read_with(cx, |root, _| root.ai.summary_expanded));
    click(cx, "ai-order-1");
    draw(cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.current_file, 2);
        assert_eq!(store.file_filter, "Feature");
        assert!(matches!(store.owner_filter, Some(OwnerFilter::Unowned)));
    });
    assert_eq!(cx.update(|w, app| w.focused(app)).unwrap(), diff_focus);
    assert!(cx.debug_bounds("ai-panel").is_some());
    cx.simulate_keystrokes("tab");
    assert_ne!(cx.update(|w, app| w.focused(app)).unwrap(), diff_focus);
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(cx.update(|w, app| w.focused(app)).unwrap(), diff_focus);

    click(cx, "ai-risk-0");
    draw(cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.current_file, 3);
        assert_eq!(store.file_filter, "Feature");
        assert!(matches!(store.owner_filter, Some(OwnerFilter::Unowned)));
    });
    click(cx, "ai-summary-tab");
    draw(cx);
    assert!(!root.read_with(cx, |root, _| root.ai.summary_open()));
    assert_eq!(
        cx.debug_bounds("diff-pane").unwrap().size,
        original_diff.size
    );
    click(cx, "overview-tab");
    click(cx, "ai-pre-review-tab");
    click(cx, "files-tab");
    click(cx, "ai-summary-tab");
    assert!(fixture.one_shot.configs().is_empty());
    click(cx, "ai-profile");
    draw(cx);
    assert!(cx.debug_bounds("ai-profile-override").is_some());
    click(cx, "ai-profile");

    fixture
        .one_shot
        .set_error(Some("rate limited, private-debug-data"));
    click(cx, "ai-run");
    assert_eq!(fixture.one_shot.configs().len(), 1);
    drain(&root, &fixture, cx);
    click(cx, "ai-copy-error");
    let copied = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(copied.contains("Rate limit") && !copied.contains("private-debug-data"));
    inspect_pr(&root, cx, |store| assert!(store.summary.is_some()));
}

#[gpui::test]
fn shell_discuss_falls_back_to_one_pane_and_resizes_when_wide(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    let store = fixture.s();
    let line = first_addition(store, 0);
    let thread = review_buddy_core::DiscussThread::new(
        store.pr_ref.clone(),
        review_buddy_core::CodeAnchor::new(
            store.files()[0].path().to_owned(),
            DiffSide::Right,
            line,
            line,
        ),
        store.detail.as_ref().unwrap().head_oid.clone(),
        0,
    );
    store.active_discuss_id = Some(thread.id.clone());
    store.update_discuss_thread(thread);
    fixture.app.ui.show_discuss_panel = true;
    let (root, cx) = mount_shell(&mut fixture, cx);
    cx.simulate_resize(size(px(680.), px(620.)));
    draw(cx);
    assert!(cx.debug_bounds("discuss-close").is_some());
    assert_eq!(
        cx.debug_bounds("discuss-surface").unwrap().size.width,
        px(680.)
    );

    click(cx, "discuss-anchor");
    draw(cx);
    assert!(!root.read_with(cx, |root, _| root.state.ui.show_discuss_panel));
    assert!(cx.debug_bounds("files-surface").is_some());
    cx.simulate_resize(size(px(1200.), px(800.)));
    click(cx, "discuss-toggle");
    draw(cx);
    let grip = cx.debug_bounds("discuss-resize").unwrap().center();
    let before = cx.debug_bounds("files-surface").unwrap().size.width;
    let mut drag = grip;
    cx.simulate_mouse_move(grip, None, Modifiers::none());
    cx.simulate_mouse_down(grip, gpui::MouseButton::Left, Modifiers::none());
    drag.x -= px(20.);
    cx.simulate_mouse_move(drag, gpui::MouseButton::Left, Modifiers::none());
    drag.x -= px(45.);
    cx.simulate_mouse_move(drag, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(drag, gpui::MouseButton::Left, Modifiers::none());
    draw(cx);
    let after = cx.debug_bounds("files-surface").unwrap().size.width;
    assert!(
        after < before && after >= px(600.),
        "files width {before} → {after}"
    );
}

#[gpui::test]
fn discuss_widgets_restore_stop_transfer_draft_and_commit_locally(cx: &mut TestAppContext) {
    let settings = AppSettings {
        ai_actions: [(
            Action::Fix,
            Profile {
                provider: Provider::Codex,
                ..Profile::default()
            }.into(),
        )]
        .into(),
        ..Default::default()
    };
    let mut fixture = Harness::with(Opts {
        settings,
        ..Default::default()
    });
    fixture.load();
    let (root, cx) = mount(&mut fixture, cx);
    let select = |file, cx: &mut VisualTestContext| {
        edit_pr(&root, cx, |store| {
            store.select(
                file,
                DiffSide::Right,
                first_addition(store, file),
                false,
                None,
            );
        })
    };
    select(0, cx);
    click(cx, "fixture-discuss-selection");
    let id = inspect_pr(&root, cx, |store| store.active_discuss_id.clone().unwrap());
    drain(&root, &fixture, cx);
    draw(cx);
    click(cx, "review-text-editor");
    cx.simulate_keystrokes("q");
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    });
    drain(&root, &fixture, cx);
    let session = fixture.sessions.get(0);
    session.event(Event::TextDelta {
        message_id: Some("answer".into()),
        text: "First answer".into(),
    });
    drain(&root, &fixture, cx);
    let delta = inspect_pr(&root, cx, |s| {
        let visible = s.controllers[&id].messages().last().unwrap();
        assert!(visible.is_streaming);
        visible.id.clone()
    });
    click(cx, selector("discuss-copy-", &delta));
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("First answer")
    );
    session.event(Event::Assistant {
        message_id: "tool-message".into(),
        blocks: vec![ContentBlock::ToolUse {
            id: "tool".into(),
            name: "Read".into(),
            input: json!({"file_path":"fixture.txt"}).to_string(),
        }],
    });
    session.event(Event::ToolResults(vec![ToolResult {
        tool_use_id: "tool".into(),
        content: "fixture tool output".into(),
        is_error: false,
    }]));
    session.reply("First answer", "restorable-session");
    drain(&root, &fixture, cx);
    click(cx, "discuss-tool-tool");
    click(cx, "discuss-copy-tool-tool");
    assert!(cx
        .read_from_clipboard()
        .unwrap()
        .text()
        .unwrap()
        .contains("fixture tool output"));

    click(cx, "discuss-back");
    select(1, cx);
    click(cx, "fixture-discuss-selection");
    let other = inspect_pr(&root, cx, |store| store.active_discuss_id.clone().unwrap());
    click(cx, "discuss-delete");
    edit_pr(&root, cx, |store| {
        assert!(!store.discuss_threads.contains_key(&other));
        store.services.store.flush_pr(&store.pr_ref);
        let saved = store.services.store.load(&store.pr_ref);
        let thread = saved
            .discuss_threads
            .into_iter()
            .find(|thread| thread.id == id)
            .unwrap();
        assert_eq!(thread.session_id.as_deref(), Some("restorable-session"));
        store.controllers.remove(&id).unwrap().shutdown();
        store.discuss_threads.insert(id.clone(), thread);
    });
    click(cx, selector("discuss-open-", &id));
    click(cx, "review-text-editor");
    cx.simulate_keystrokes("s t o p");
    click(cx, "discuss-send");
    drain(&root, &fixture, cx);
    let resumed = fixture.sessions.get(1);
    assert_eq!(
        resumed.config.resume_session_id.as_deref(),
        Some("restorable-session")
    );
    click(cx, "discuss-stop");
    assert_eq!(resumed.interrupts.load(Ordering::SeqCst), 1);
    inspect_pr(&root, cx, |store| {
        assert!(!store.controllers[&id].can_stop())
    });
    resumed.event(Event::Result(RunResult {
        subtype: "cancelled".into(),
        ..Default::default()
    }));
    drain(&root, &fixture, cx);

    click(cx, "discuss-profile-discuss");
    click(cx, "ai-profile-override");
    click(cx, "ai-provider");
    click(cx, "ai-provider-option-1");
    click(cx, "discuss-profile-discuss");
    click(cx, "review-text-editor");
    cx.simulate_keystrokes("n e w");
    click(cx, "discuss-send");
    assert_eq!(fixture.sessions.count(), 2);
    click(cx, "discuss-transfer-cancel");
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.controllers[&id].input, "new")
    });
    click(cx, "discuss-send");
    click(cx, "discuss-transfer-without");
    drain(&root, &fixture, cx);
    let new_session = fixture.sessions.get(2);
    assert!(!new_session.sent()[0].contains("First answer"));
    new_session.reply("New answer", "new-session");
    drain(&root, &fixture, cx);

    fixture.one_shot.set_text(Some("Fixture draft"));
    click(cx, "discuss-draft");
    click(cx, "discuss-transfer-send");
    click(cx, "discuss-stop-draft");
    drain(&root, &fixture, cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.controllers[&id].draft_state, TaskState::Cancelled);
        assert!(store.composers.is_empty());
    });
    click(cx, "discuss-draft");
    click(cx, "discuss-transfer-send");
    drain(&root, &fixture, cx);
    assert!(fixture.one_shot.last_prompt().contains("New answer"));
    inspect_pr(&root, cx, |store| {
        let draft = store
            .composers
            .values()
            .find(|c| c.text == "Fixture draft")
            .unwrap();
        assert_eq!(draft.anchor(), Some(&store.discuss_threads[&id].anchor));
        assert_eq!(draft.revision, store.detail.as_ref().map(|d| d.revision()));
    });

    fixture.worktrees.set_head("before");
    click(cx, "discuss-fix");
    click(cx, "discuss-transfer-send");
    drain(&root, &fixture, cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.fix_status(&id).unwrap().status, FixStatus::Running)
    });
    fixture.worktrees.set_head("after");
    fixture
        .worktrees
        .set_commits(vec![commit("after", "fixture fix")]);
    fixture
        .sessions
        .get(3)
        .reply("Committed locally", "fix-session");
    drain(&root, &fixture, cx);
    inspect_pr(&root, cx, |store| {
        assert_eq!(store.fix_status(&id).unwrap().commits, ["after"]);
        assert_eq!(store.discuss_threads[&id].fix_commits, ["after"]);
    });
    assert!(!fixture
        .worktrees
        .calls()
        .iter()
        .any(|call| call.starts_with("push")));
    assert!(!fixture
        .demo
        .calls()
        .iter()
        .any(|call| call == "startReview"));
}
