use std::{cell::RefCell, process::ExitCode, rc::Rc};

use review_buddy_core::language::{InterfaceLanguage, Language};

use super::*;

/// Draws native scenes even on a locked display, which has no display-link callbacks.
pub(crate) fn verify_window(
    handle: WindowHandle<ReviewBuddyWindow>,
    expected_files: usize,
    benchmark: bool,
    exit: Rc<RefCell<ExitCode>>,
    cx: &mut App,
) {
    let executor = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let result = async {
            for attempt in 0..2 {
                let mut ready = false;
                for _ in 0..400 {
                    ready = scene(handle, cx, |view, _, cx| {
                        if expected_files == 2000 {
                            view.update(cx, |root, _| {
                                if let Some(pr) = root.state.current_pr_mut() {
                                    if matches!(pr.load_state, LoadState::Loaded)
                                        && matches!(pr.owner_lookup, crate::pr_store::OwnerLookup::Idle)
                                    {
                                        pr.request_codeowners();
                                    }
                                }
                            });
                        }
                        let state = &view.read(cx).state;
                        state.current_pr().is_some_and(|pr| {
                            matches!(pr.load_state, LoadState::Loaded)
                                && (expected_files != 2000 || matches!(pr.owner_lookup, crate::pr_store::OwnerLookup::Ready(..)))
                        })
                            && state.inbox.sections.iter().all(|section| !section.is_loading && !section.items.is_empty())
                    })?;
                    if ready { break; }
                    executor.timer(Duration::from_millis(25)).await;
                }
                if !ready {
                    return Err("Timed out waiting for the real model queue".to_string());
                }
                scene(handle, cx, |view, window, cx| {
                    let pr = view.read(cx).state.current_pr().expect("Synthetic PR");
                    assert_eq!(pr.files().len(), expected_files);
                    assert_eq!(pr.detail.as_ref().unwrap().pr_ref, PRRef::new("demo", "synthetic", 1));
                    draw(window, cx);
                })?;
                if attempt == 0 {
                    if expected_files == 2000 {
                        scene(handle, cx, |view, window, cx| {
                            crate::gpui_ui::files_changed::verify::window(&view, window, cx);
                            if benchmark {
                                crate::gpui_ui::files_changed::verify::cpu(&view, window, cx);
                            }
                        })?;
                    }
                    exercise_window(handle, cx)?;
                } else {
                    scene(handle, cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("cmd-w").unwrap(), cx);
                    })?;
                    if !cx.update(|cx| cx.windows().is_empty()).map_err(|error| error.to_string())? {
                        return Err("Cmd+W left the synthetic window open".into());
                    }
                }
            }
            Ok::<_, String>(())
        }.await;
        match result {
            Ok(()) => println!("PASS: native GPUI draw, keyboard, inbox, settings, language and menus, PR opening, retry, and close ({expected_files} files)"),
            Err(error) => {
                eprintln!("GPUI verification failed: {error}");
                *exit.borrow_mut() = ExitCode::FAILURE;
                let _ = cx.update(|cx| cx.quit());
            }
        }
    }).detach();
}

fn scene<T>(
    handle: WindowHandle<ReviewBuddyWindow>,
    cx: &AsyncApp,
    step: impl FnOnce(Entity<ReviewBuddyWindow>, &mut Window, &mut App) -> T,
) -> Result<T, String> {
    let handle: AnyWindowHandle = handle.into();
    cx.update(|cx| {
        handle.update(cx, |root, window, cx| {
            step(root.downcast().expect("Review Buddy root"), window, cx)
        })
    })
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

fn draw(window: &mut Window, cx: &mut App) {
    window.refresh();
    window.draw(cx).clear();
}

fn press(key: &str, window: &mut Window, cx: &mut App) {
    assert!(
        window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx),
        "Unhandled {key}"
    );
    draw(window, cx);
}

fn exercise_window(handle: WindowHandle<ReviewBuddyWindow>, cx: &AsyncApp) -> Result<(), String> {
    scene(handle, cx, |view, window, cx| {
        let prior_language = view.read(cx).state.services.settings().interface_language;
        assert_menu(prior_language.resolve(), cx);
        press("cmd-l", window, cx);
        press("a", window, cx);
        press("enter", window, cx);
    })?;
    scene(handle, cx, |view, window, cx| {
        let prior_language = view.read(cx).state.services.settings().interface_language;
        let input = view.read(cx).open_input.clone();
        assert!(view.read(cx).open_invalid);
        for (language, menu_language, hint) in [
            (
                InterfaceLanguage::Russian,
                Language::Russian,
                "Введите ссылку на PR в GitHub или owner/repo#number.",
            ),
            (
                InterfaceLanguage::English,
                Language::English,
                "Enter a GitHub pull request URL or owner/repo#number.",
            ),
        ] {
            view.update(cx, |root, cx| {
                root.state
                    .update_settings(|s| s.interface_language = language);
                cx.notify();
            });
            draw(window, cx);
            assert_menu(menu_language, cx);
            assert_eq!(pr_hint(), hint);
            assert!(view.read(cx).open_invalid);
            assert!(input.focus_handle(cx).is_focused(window));
            assert_eq!(input.read(cx).value(), "a");
        }
        view.update(cx, |root, cx| {
            root.state
                .update_settings(|s| s.interface_language = prior_language);
            cx.notify();
        });
        draw(window, cx);
        press("escape", window, cx);
        input.update(cx, |input, cx| input.set_value("", cx));
        let masked = cx.new(|cx| TextInput::new("x🦊", "", cx).masked());
        masked.update(cx, |input, cx| {
            let mut actual = None;
            assert_eq!(
                input
                    .text_for_range(0..3, &mut actual, window, cx)
                    .as_deref(),
                Some("•••")
            );
            assert_eq!(actual, Some(0..3));
        });
        press("cmd-k", window, cx);
        assert!(view.read(cx).commands.is_open());
        press("escape", window, cx);
        assert!(!view.read(cx).commands.is_open());
        press("cmd-,", window, cx);
        assert!(view.read(cx).state.ui.show_settings);
        press("escape", window, cx);
        assert!(!view.read(cx).state.ui.show_settings);
        press("cmd-l", window, cx);
        assert!(view.read(cx).state.ui.show_open_url);
        press("enter", window, cx);
    })?;
    // TextInput emits events that GPUI delivers after the enclosing update.
    scene(handle, cx, |view, window, cx| {
        assert!(view.read(cx).open_invalid);
        let input = view.read(cx).open_input.clone();
        press("a", window, cx);
        assert_eq!(input.read(cx).value(), "a");
        input.update(cx, |input, cx| input.set_value("demo/synthetic#1", cx));
        press("enter", window, cx);
    })?;
    scene(handle, cx, |view, window, cx| {
        assert!(!view.read(cx).state.ui.show_open_url);
        draw(window, cx);
        press("cmd-l", window, cx);
        let input = view.read(cx).open_input.clone();
        input.update(cx, |input, cx| {
            input.set_value("https://github.com/demo/synthetic/pull/1/files", cx)
        });
        press("enter", window, cx);
    })?;
    scene(handle, cx, |view, window, cx| {
        assert!(!view.read(cx).state.ui.show_open_url);
        assert_eq!(
            view.read(cx).state.current,
            Some(PRRef::new("demo", "synthetic", 1))
        );
        draw(window, cx);
        let before = window.focused(cx);
        press("tab", window, cx);
        assert_ne!(before, window.focused(cx));
        press("shift-tab", window, cx);

        view.update(cx, |shell, cx| shell.switch_tab(true, window, cx));
        draw(window, cx);
        assert!(view.read(cx).state.current_pr().unwrap().show_overview);
        view.update(cx, |shell, cx| shell.switch_tab(false, window, cx));
        draw(window, cx);
        assert!(!view.read(cx).state.current_pr().unwrap().show_overview);

        view.update(cx, |shell, cx| {
            let pr = shell.state.current_pr_mut().unwrap();
            pr.diff = None;
            pr.load_state = LoadState::Failed("Synthetic load error".into());
            cx.notify();
        });
        draw(window, cx);
        view.update(cx, |shell, cx| shell.retry(window, cx));
        assert!(!matches!(
            view.read(cx).state.current_pr().unwrap().load_state,
            LoadState::Failed(_)
        ));
    })
}

fn assert_menu(language: Language, cx: &App) {
    let menus = cx.get_menus().expect("native menus");
    let (file, open) = match language {
        Language::English => ("File", "Open Pull Request…"),
        Language::Russian => ("Файл", "Открыть PR…"),
    };
    assert_eq!(menus[1].name.as_str(), file);
    assert!(matches!(
        &menus[1].items[0],
        OwnedMenuItem::Action { name, action, .. }
            if name == open && action.as_any().is::<OpenPullRequest>()
    ));
}
