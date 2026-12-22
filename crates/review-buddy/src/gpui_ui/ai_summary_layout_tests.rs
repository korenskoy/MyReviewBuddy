use gpui::{point, px, size, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase};
use review_buddy_core::{ai::Action, AISummary, ReadingItem, Risk};

use super::ReviewBuddyWindow;
use crate::{app::AppState, rt::Spawner, tests::support::Harness};

#[gpui::test]
fn summary_file_labels_fit_and_reasons_wrap_at_narrow_widths(cx: &mut TestAppContext) {
    let mut fixture = Harness::new();
    fixture.load();
    let paths = [fixture.path(0), fixture.path(1), fixture.path(2)];
    fixture.s().summary = Some(AISummary {
        summary: "Updates the pipeline and moves shared scoring into `Result`.".into(),
        reading_order: paths.iter().zip([
            "Explains the new `fetchUser` contract and why callers now handle a missing result.",
            "Updates the main call site.",
            "Moves scoring into `Result`.",
        ]).map(|(path, reason)| ReadingItem { path: path.clone(), reason: reason.into() }).collect(),
        risks: vec![Risk {
            path: Some(paths[0].clone()),
            description: "Distinguish missing users from network failures.".into(),
        }],
        head_sha: None,
        run: None,
        created_at: None,
    });
    let spare = AppState::new(fixture.services.clone(), fixture.app.spawner.clone());
    let app = std::mem::replace(&mut fixture.app, spare);
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let (_, jobs) = Spawner::inline();
        let (_, wake) = async_channel::bounded(1);
        let mut root = ReviewBuddyWindow::new(app, jobs, wake, false, window, cx);
        root.ai.show(Action::Summary);
        root
    });

    // At 1080 pt the inbox and file tree can leave less width than the long reason.
    for (width, wide) in [(1440., true), (520., false)] {
        cx.simulate_resize(size(px(width), px(750.)));
        cx.update(|window, app| {
            window.refresh();
            window.draw(app).clear(app);
        });
        let panel = cx.debug_bounds("ai-panel").unwrap();
        for id in ["ai-order-0", "ai-order-1", "ai-order-2", "ai-risk-0"] {
            let link = cx.debug_bounds(id).unwrap();
            assert!(
                (px(35.)..px(130.)).contains(&link.size.width),
                "{id}: {link:?}"
            );
            assert!(link.right() < panel.right());
        }
        let link = cx.debug_bounds("ai-order-0").unwrap();
        let reason = cx.debug_bounds("ai-order-reason-0").unwrap();
        assert!(reason.size.width >= panel.size.width / 2.);
        assert!(reason.right() < panel.right());
        if wide {
            assert_eq!(link.top(), reason.top());
            assert!(link.right() < reason.left());
        } else if link.top() == reason.top() {
            assert!(link.right() < reason.left());
        } else {
            assert!(link.bottom() <= reason.top());
        }
        let mut risk = cx.debug_bounds("ai-risk-reason-0").unwrap();
        if !wide && risk.bottom() >= panel.bottom() {
            cx.simulate_event(ScrollEvent {
                source: gpui::ScrollSource::Pointer,
                position: panel.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-100.))),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
            });
            cx.update(|window, app| {
                window.refresh();
                window.draw(app).clear(app);
            });
            risk = cx.debug_bounds("ai-risk-reason-0").unwrap();
        }
        assert!(
            risk.bottom() < panel.bottom(),
            "{risk:?} must fit in {panel:?}"
        );
    }
}
