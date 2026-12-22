pub(crate) mod ai;
pub(crate) mod commands;
pub(crate) mod controls;
mod diff_geometry;
mod diff_theme;
pub(crate) mod discuss;
pub(crate) mod files_changed;
mod files_tree;
mod i18n;
#[cfg(target_os = "macos")]
mod mac_icon;
mod markdown_layout;
mod markdown_media;
pub(crate) mod overview;
pub(crate) mod push;
pub(crate) mod review;
mod selectable_text;
pub(crate) mod settings;
pub(crate) mod shell;
pub(crate) mod text_editor;

use std::{cell::RefCell, process::ExitCode, rc::Rc, sync::Arc};

use gpui::{prelude::*, *};
use review_buddy_core::{persistence::*, support::synthetic::Shape, PRRef};

use crate::{
    app::AppState,
    demo::DemoGitHub,
    rt::{Spawner, Wake},
    services::Services,
};

use i18n::{set_language, t};
use shell::{
    CloseWindow, Dismiss, NextFocus, OpenPullRequest, PreviousFocus, Quit, RefreshPullRequest,
    ReviewBuddyWindow, ShowSettings, SubmitReview, ToggleDiscuss, ToggleInbox,
};

pub(super) fn run(args: Vec<String>) -> ExitCode {
    let arg = |key| {
        args.iter()
            .position(|a| a == key)
            .and_then(|i| args.get(i + 1))
    };
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--ui-script" | "--snapshot" | "--snap-dir" | "--perf-run" | "--perf-only"
        )
    }) {
        eprintln!("Build with --no-default-features --features egui-ui to run the legacy automation flags. GPUI supports --gpui-verify-window and --gpui-bench-cpu.");
        return ExitCode::FAILURE;
    }
    let synthetic = args.iter().any(|a| a == "--synthetic");
    let benchmark = args.iter().any(|a| a == "--gpui-bench-cpu");
    let verify = benchmark || args.iter().any(|a| a == "--gpui-verify-window");
    if verify && !synthetic {
        eprintln!("GPUI window verification requires --synthetic");
        return ExitCode::FAILURE;
    }
    let shape = match arg("--synthetic").map(String::as_str) {
        Some("small") => Shape::SMALL,
        Some("huge") => Shape::HUGE,
        _ => Shape::LARGE,
    };
    if benchmark && shape != Shape::HUGE {
        eprintln!("--gpui-bench-cpu requires --synthetic huge");
        return ExitCode::FAILURE;
    }
    let mut synthetic_root = match synthetic
        .then(|| tempfile::Builder::new().prefix("rb-synthetic-").tempdir())
        .transpose()
    {
        Ok(root) => root,
        Err(error) => {
            eprintln!("Could not create temporary storage: {error}");
            return ExitCode::FAILURE;
        }
    };
    let services = if let Some(root) = &synthetic_root {
        Services::new(
            Arc::new(DemoGitHub::synthetic(shape, 25)),
            Arc::new(LocalStore::new(root.path())),
            AppSettings::default(),
            None,
            None,
        )
    } else {
        Services::live()
    };

    // At most one wake needs to be pending. Results stay in the shared model queue.
    let (wake_tx, wake_rx) = async_channel::bounded(1);
    let (spawner, jobs) = Spawner::new(Some(Wake::new(move || {
        let _ = wake_tx.try_send(());
    })));
    let spawner = spawner.tracked();
    let deep_link = spawner.clone();
    let mut state = AppState::new(Arc::new(services), spawner);
    let launch_pr = arg("--open")
        .and_then(|raw| PRRef::parse(raw))
        .or_else(|| (args.len() == 2).then(|| PRRef::parse(&args[1])).flatten());
    let invalid_open = !synthetic && launch_pr.is_none() && args.iter().any(|a| a == "--open");
    state.refresh_inbox();
    if let Some(pr) = if synthetic {
        Some(PRRef::new("demo", "synthetic", 1))
    } else {
        launch_pr
    } {
        state.open(pr);
    }
    if !synthetic {
        crate::storage::start_on_launch(&mut state);
    }

    let status = Rc::new(RefCell::new(ExitCode::SUCCESS));
    let result = status.clone();
    let application = gpui_platform::application();
    application.on_open_urls(move |urls| {
        if let Some(pr) = urls.iter().find_map(|url| PRRef::parse(url)) {
            deep_link.post(Box::new(move |state| {
                state.open(pr);
                state.ui.show_open_url = false;
                state.ui.show_settings = false;
            }));
        }
    });
    application.run(move |cx| {
        let quit_status = result.clone();
        cx.on_app_quit(move |_| {
            let root = synthetic_root.take();
            let status = *quit_status.borrow();
            async move {
                drop(root);
                // AppKit terminates the process without returning from its run loop.
                if status != ExitCode::SUCCESS {
                    std::process::exit(1);
                }
            }
        })
        .detach();
        controls::bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("cmd-l", OpenPullRequest, None),
            KeyBinding::new("cmd-,", ShowSettings, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("tab", NextFocus, None),
            KeyBinding::new("shift-tab", PreviousFocus, None),
            KeyBinding::new("escape", Dismiss, None),
            KeyBinding::new("cmd-r", RefreshPullRequest, None),
            KeyBinding::new("cmd-enter", SubmitReview, None),
            KeyBinding::new("ctrl-cmd-s", ToggleInbox, None),
            KeyBinding::new("cmd-\\", ToggleDiscuss, None),
        ]);
        text_editor::TextEditor::bind_keys(cx);
        selectable_text::bind_keys(cx);
        commands::bind_keys(cx);
        set_language(state.services.settings().interface_language.resolve());
        set_menus(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let (width, height) = if verify && shape == Shape::HUGE {
            (1280., 760.)
        } else if verify {
            (660., 740.)
        } else {
            (1120., 740.)
        };
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(400.), px(360.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Review Buddy".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opening = cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let mut root =
                    ReviewBuddyWindow::new(state, jobs, wake_rx, invalid_open, window, cx);
                if synthetic {
                    root.settings = settings::SettingsView::synthetic();
                }
                root
            })
        });

        cx.spawn(async move |cx| {
            let opened = opening.await;
            cx.update(|cx| match opened {
                Ok(window) => {
                    cx.activate(true);
                    #[cfg(target_os = "macos")]
                    if !mac_icon::install(verify) {
                        eprintln!("AppKit did not accept the Review Buddy icon");
                        if verify {
                            *result.borrow_mut() = ExitCode::FAILURE;
                            cx.quit();
                            return;
                        }
                    }
                    if verify {
                        #[cfg(target_os = "macos")]
                        println!("PASS: installed Review Buddy's icon into AppKit");
                        shell::verify_window(window, shape.files, benchmark, result, cx);
                    }
                }
                Err(error) => {
                    eprintln!("Could not open Review Buddy: {error}");
                    *result.borrow_mut() = ExitCode::FAILURE;
                    cx.quit();
                }
            });
        })
        .detach();
    });
    let exit = *status.borrow();
    exit
}

fn set_menus(cx: &App) {
    cx.set_menus(vec![
        Menu {
            name: "Review Buddy".into(),
            disabled: false,
            items: vec![
                MenuItem::action(t("Settings…", "Настройки…"), ShowSettings),
                MenuItem::separator(),
                MenuItem::action(t("Quit Review Buddy", "Завершить Review Buddy"), Quit),
            ],
        },
        Menu {
            name: t("File", "Файл").into(),
            disabled: false,
            items: vec![
                MenuItem::action(t("Open Pull Request…", "Открыть PR…"), OpenPullRequest),
                MenuItem::action(t("Close Window", "Закрыть окно"), CloseWindow),
            ],
        },
        controls::edit_menu(),
    ]);
}
