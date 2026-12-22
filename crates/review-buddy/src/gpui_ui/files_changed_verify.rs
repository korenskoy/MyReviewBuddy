//! Native fixture checks. The caller supplies a window on the macOS main thread
//! and an already loaded DemoGitHub HUGE PR with mock CODEOWNERS.
use gpui::{px, rgb, App, Entity, Keystroke, TextRun, Window};
use review_buddy_core::{diff::layout::DiffViewMode, CodeAnchor, DiffSide, LineKind};
use std::time::{Duration, Instant};

use super::{visible_file, CodeTypography, ReviewBuddyWindow};
use crate::gpui_ui::diff_geometry::DisplayLine;
use crate::pr_store::{OwnerFilter, OwnerLookup};

fn draw(window: &mut Window, cx: &mut App) {
    window.refresh();
    window.draw(cx).clear(cx);
}

#[allow(dead_code)]
pub(crate) fn window(root: &Entity<ReviewBuddyWindow>, window: &mut Window, cx: &mut App) {
    use DiffViewMode::*;
    let assert_file = |index, cx: &App| {
        let view = root.read(cx);
        let store = view.state.current_pr().expect("synthetic PR");
        let row = view
            .files
            .rows
            .row(view.files.diff_list.logical_scroll_top().item_ix)
            .unwrap();
        assert_eq!(
            store.layout.as_ref().unwrap().file_header_row(index),
            Some(row)
        );
        assert_eq!(store.current_file, index);
    };

    for mode in [Unified, Split] {
        root.update(cx, |root, _| {
            root.state.current_pr_mut().unwrap().set_mode(mode)
        });
        draw(window, cx);
        for file in [0, 1000, 1999] {
            root.update(cx, |root, _| {
                root.files.jump(root.state.current_pr_mut().unwrap(), file)
            });
            draw(window, cx);
            assert_file(file, cx);
        }
    }

    root.update(cx, |root, _| {
        root.files.jump(root.state.current_pr_mut().unwrap(), 0)
    });
    draw(window, cx);
    let (path, lines) = {
        let root = root.read(cx);
        let store = root.state.current_pr().unwrap();
        let layout = store.layout.as_ref().unwrap();
        let first = &layout.diff.files[0];
        let lines: Vec<_> = first
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Deletion)
            .take(2)
            .map(|l| i64::from(l.old_line))
            .collect();
        for &line in &lines {
            let layout_row = layout.row(0, DiffSide::Left, line).unwrap();
            let index = root.files.rows.index(0, layout_row).unwrap();
            assert!(root.files.diff_list.bounds_for_item(index).is_some());
        }
        (first.path().to_owned(), lines)
    };
    root.update(cx, |root, _| {
        let store = root.state.current_pr_mut().unwrap();
        store.select(0, DiffSide::Left, lines[0], false, None);
        store.select(0, DiffSide::Left, lines[1], true, None);
    });
    draw(window, cx);
    let anchor = CodeAnchor::new(&path, DiffSide::Left, lines[0], lines[1]);
    assert_eq!(
        root.read(cx)
            .state
            .current_pr()
            .unwrap()
            .selection
            .as_ref()
            .unwrap()
            .anchor(),
        anchor
    );
    let focus = root.read(cx).files.diff_focus.clone().unwrap();
    window.focus(&focus, cx);
    draw(window, cx);
    assert!(window.dispatch_keystroke(Keystroke::parse("s").unwrap(), cx));
    draw(window, cx);
    assert_eq!(
        root.read(cx).state.current_pr().unwrap().view_mode(),
        Unified
    );
    assert!(window.dispatch_keystroke(Keystroke::parse("c").unwrap(), cx));
    draw(window, cx);
    assert!(root
        .read(cx)
        .state
        .current_pr()
        .unwrap()
        .composers
        .values()
        .any(|c| c.anchor() == Some(&anchor)));

    root.update(cx, |root, _| {
        let store = root.state.current_pr_mut().unwrap();
        assert!(matches!(store.owner_lookup, OwnerLookup::Ready(..)));
        store.select(0, DiffSide::Left, lines[0], false, None);
        store.set_owner_filter(Some(OwnerFilter::Owner("@demo/platform".into())));
        store.file_filter = "File0.".into();
    });
    draw(window, cx);
    let view = root.read(cx);
    assert_eq!(view.files.rows.file_count(), 1);
    assert!(visible_file(view, &path).is_some());
    let store = view.state.current_pr().unwrap();
    assert!(view.files.selected_anchor(store).is_some());
    let hidden = store
        .files()
        .iter()
        .find(|f| f.path().ends_with("/File1.swift"))
        .unwrap();
    assert!(visible_file(view, hidden.path()).is_none());
    root.update(cx, |root, _| {
        root.state.current_pr_mut().unwrap().file_filter = "File1.swift".into();
    });
    draw(window, cx);
    assert_eq!(root.read(cx).files.rows.len(), 0);
    assert!(root
        .read(cx)
        .state
        .current_pr()
        .unwrap()
        .selection
        .is_none());
    root.update(cx, |root, _| {
        let store = root.state.current_pr_mut().unwrap();
        store.file_filter.clear();
        store.set_owner_filter(None);
    });
    draw(window, cx);
    check_panned_text(root, window, cx);
    let size = window.viewport_size();
    println!("PASS native draw: first/middle/last in both modes, CODEOWNERS intersection, exact LEFT comment range and panned UTF-8 hit; {:.0}×{:.0} pt at {}×",
        f32::from(size.width), f32::from(size.height), window.scale_factor());
}

fn check_panned_text(root: &Entity<ReviewBuddyWindow>, window: &Window, cx: &App) {
    let source = "\tlet résumé = value_0123456789; ".repeat(120);
    let target = source.rfind("value_").unwrap();
    let code = DisplayLine::new(&source);
    let settings = root.read(cx).state.services.settings();
    let ty = CodeTypography::from_settings(&settings, window);
    let shaped = window.text_system().shape_line(
        code.text.clone().into(),
        ty.size,
        &[TextRun {
            len: code.text.len(),
            font: ty.font,
            color: rgb(0).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let x = shaped.x_for_index(code.display_byte(target));
    let left = px(170.);
    let pan = x - px(41.);
    assert!(pan > px(1500.));
    assert_eq!(code.hit(&shaped, left + x - pan, left, pan), target);
}

#[allow(dead_code)]
pub(crate) fn cpu(root: &Entity<ReviewBuddyWindow>, window: &mut Window, cx: &mut App) {
    use DiffViewMode::*;
    draw(window, cx);
    let run = |window: &mut Window,
               cx: &mut App,
               label: &str,
               count: usize,
               step: &mut dyn FnMut(&mut ReviewBuddyWindow, usize)| {
        let mut samples = Vec::with_capacity(count);
        let mut action_times = Vec::with_capacity(count);
        for i in 0..count {
            let start = Instant::now();
            root.update(cx, |root, _| step(root, i));
            action_times.push(start.elapsed());
            let start = Instant::now();
            draw(window, cx);
            samples.push(start.elapsed());
        }
        let stat = |samples: &[Duration], p: usize| {
            samples[(p * samples.len()).div_ceil(100) - 1].as_secs_f64() * 1000.
        };
        samples.sort_unstable();
        action_times.sort_unstable();
        println!(
            "{label} n={count} draw_ms={:.2}/{:.2}, action_ms={:.2}/{:.2} (p50/p95)",
            stat(&samples, 50),
            stat(&samples, 95),
            stat(&action_times, 50),
            stat(&action_times, 95)
        );
    };
    println!("Native GPUI Window::draw elapsed CPU-side wall time, including scene finalization. Excludes GPU/presentation and store mutation before draw.");
    for mode in [Unified, Split] {
        root.update(cx, |root, _| {
            let store = root.state.current_pr_mut().unwrap();
            assert_eq!(store.files().len(), 2000);
            store.set_mode(mode);
        });
        draw(window, cx);
        root.update(cx, |root, _| root.files.scroll(0));
        draw(window, cx);
        run(window, cx, "Warmup", 16, &mut |root, _| {
            root.files.scroll_pixels(px(60.))
        });
        run(
            window,
            cx,
            &format!("{mode:?} 60pt"),
            180,
            &mut |root, _| root.files.scroll_pixels(px(60.)),
        );
        run(
            window,
            cx,
            &format!("{mode:?} 900pt"),
            120,
            &mut |root, _| root.files.scroll_pixels(px(900.)),
        );
        assert!(
            root.read(cx).files.diff_list.logical_scroll_top().item_ix > 5000,
            "scroll actions must advance into the fixture"
        );
        run(
            window,
            cx,
            &format!("{mode:?} jumps"),
            if mode == Split { 13 } else { 12 },
            &mut |root, i| {
                root.files
                    .jump(root.state.current_pr_mut().unwrap(), [0, 1000, 1999][i % 3]);
            },
        );
    }
    run(window, cx, "Mode switches", 14, &mut |root, _| {
        root.state.current_pr_mut().unwrap().toggle_mode()
    });
}
