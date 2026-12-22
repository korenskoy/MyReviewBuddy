use gpui::{prelude::*, *};
use review_buddy_core::persistence::SidebarWidths;

use super::ReviewBuddyWindow;
use crate::gpui_ui::{
    controls::{Palette, Tooltip},
    i18n::t,
};

pub(super) const GRIP: Pixels = px(6.);
pub(super) const TILED_FILES_MIN: Pixels = px(610.);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sidebar {
    Inbox,
    Files,
    Discuss,
}

impl Sidebar {
    fn id(self) -> &'static str {
        match self {
            Self::Inbox => "inbox-resize",
            Self::Files => "files-resize",
            Self::Discuss => "discuss-resize",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Inbox => t("Resize Inbox", "Изменить ширину входящих"),
            Self::Files => t("Resize file tree", "Изменить ширину дерева файлов"),
            Self::Discuss => t("Resize Discuss", "Изменить ширину Discuss"),
        }
    }

    pub(super) fn min(self) -> Pixels {
        match self {
            Self::Inbox => px(200.),
            Self::Files => px(156.),
            Self::Discuss => px(290.),
        }
    }

    pub(super) fn max(self) -> Pixels {
        match self {
            Self::Inbox => px(420.),
            Self::Files => px(480.),
            Self::Discuss => px(600.),
        }
    }

    fn default_width(self, window_width: Pixels) -> Pixels {
        match self {
            Self::Inbox => px(220.),
            Self::Files => (window_width * 0.18).clamp(px(156.), px(246.)),
            Self::Discuss => px(340.),
        }
    }

    fn delta(self, left_to_right: Pixels) -> Pixels {
        match self {
            Self::Inbox | Self::Files => left_to_right,
            Self::Discuss => -left_to_right,
        }
    }

    fn preference(self, widths: &mut SidebarWidths) -> &mut Option<u16> {
        match self {
            Self::Inbox => &mut widths.inbox,
            Self::Files => &mut widths.files,
            Self::Discuss => &mut widths.discuss,
        }
    }
}

pub(super) fn discuss_limit(workspace_width: Pixels) -> Option<Pixels> {
    let available = (workspace_width - TILED_FILES_MIN - GRIP).min(Sidebar::Discuss.max());
    (available >= Sidebar::Discuss.min()).then_some(available)
}

struct Resize {
    sidebar: Sidebar,
    start_x: Pixels,
    start_width: Pixels,
    width: Pixels,
    max: Pixels,
}

impl Resize {
    fn at(&self, x: Pixels) -> Pixels {
        (self.start_width + self.sidebar.delta(x - self.start_x))
            .clamp(self.sidebar.min(), self.max)
    }
}

pub(super) struct Sidebars {
    saved: SidebarWidths,
    resize: Option<Resize>,
}

impl Sidebars {
    pub(super) fn new(saved: SidebarWidths) -> Self {
        Self {
            saved,
            resize: None,
        }
    }

    pub(super) fn width(&self, sidebar: Sidebar, window: Pixels, max: Pixels) -> Pixels {
        let preference = match sidebar {
            Sidebar::Inbox => self.saved.inbox,
            Sidebar::Files => self.saved.files,
            Sidebar::Discuss => self.saved.discuss,
        };
        self.resize
            .as_ref()
            .filter(|resize| resize.sidebar == sidebar)
            .map(|resize| resize.width)
            .or_else(|| preference.map(|n| px(f32::from(n))))
            .unwrap_or_else(|| sidebar.default_width(window))
            .clamp(sidebar.min(), max)
    }
}

struct EmptyDrag;

impl Render for EmptyDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn rounded_width(width: Pixels) -> u16 {
    f32::from(width).round() as u16
}

fn save(
    root: &mut ReviewBuddyWindow,
    sidebar: Sidebar,
    width: Option<u16>,
    cx: &mut Context<ReviewBuddyWindow>,
) {
    let saved = sidebar.preference(&mut root.sidebars.saved);
    if *saved != width {
        *saved = width;
        let widths = root.sidebars.saved;
        root.state
            .update_settings(|settings| settings.sidebar_widths = widths);
    }
    cx.notify();
}

pub(super) fn grip(
    sidebar: Sidebar,
    width: Pixels,
    max: Pixels,
    p: Palette,
    cx: &Context<ReviewBuddyWindow>,
) -> Stateful<Div> {
    let id = sidebar.id();
    div()
        .id(id)
        .debug_selector(|| id.into())
        .w(GRIP)
        .h_full()
        .flex_none()
        .border_l_1()
        .border_color(if sidebar == Sidebar::Files {
            transparent_black()
        } else {
            p.border.into()
        })
        .cursor(CursorStyle::ResizeLeftRight)
        .tab_index(0)
        .hover(move |d| d.bg(p.selected).border_color(p.accent))
        .focus(move |d| d.bg(p.selected).border_color(p.accent))
        .drag_over::<Sidebar>(move |d, active, _, _| {
            if active == &sidebar {
                d.bg(p.selected).border_color(p.accent)
            } else {
                d
            }
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, event: &MouseDownEvent, _, cx| {
                root.sidebars.resize = Some(Resize {
                    sidebar,
                    start_x: event.position.x,
                    start_width: width,
                    width,
                    max,
                });
                cx.notify();
            }),
        )
        .on_drag(sidebar, |_, _, _, cx| cx.new(|_| EmptyDrag))
        .on_drag_move(
            cx.listener(move |root, event: &DragMoveEvent<Sidebar>, _, cx| {
                if *event.drag(cx) != sidebar {
                    return;
                }
                if let Some(resize) = root
                    .sidebars
                    .resize
                    .as_mut()
                    .filter(|r| r.sidebar == sidebar)
                {
                    resize.max = max;
                    let width = resize.at(event.event.position.x);
                    if width != resize.width {
                        resize.width = width;
                        cx.notify();
                    }
                }
            }),
        )
        .on_click(cx.listener(move |root, event: &ClickEvent, _, cx| {
            if event.click_count() == 2 {
                save(root, sidebar, None, cx);
            }
        }))
        .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
            let dx = match event.keystroke.key.as_str() {
                "left" => px(-16.),
                "right" => px(16.),
                _ => return,
            };
            if event.keystroke.modifiers != Modifiers::none() {
                return;
            }
            let next = (width + sidebar.delta(dx)).clamp(sidebar.min(), max);
            if next != width {
                save(root, sidebar, Some(rounded_width(next)), cx);
            }
            window.prevent_default();
            cx.stop_propagation();
        }))
        .tooltip(move |_, cx| {
            let hint = format!(
                "{} · {}",
                sidebar.hint(),
                t("Double-click to reset", "Двойной щелчок — сброс")
            );
            cx.new(|_| Tooltip(hint.into())).into()
        })
}

/// Save only after the gesture. Capture the release even if the pointer leaves the grip.
pub(super) fn release_listener(cx: &Context<ReviewBuddyWindow>) -> impl IntoElement {
    let release = cx.listener(|root, event: &MouseUpEvent, _, cx| {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(resize) = root.sidebars.resize.take() else {
            return;
        };
        if cx.has_active_drag() {
            let width = rounded_width(resize.at(event.position.x));
            if width != rounded_width(resize.start_width) {
                save(root, resize.sidebar, Some(width), cx);
                return;
            }
        }
        cx.notify();
    });
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    release(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .size(px(1.))
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests {
    use super::{ReviewBuddyWindow, Sidebar, SidebarWidths};
    use crate::{app::AppState, rt::Spawner, tests::support::Harness};
    use gpui::{
        point, px, size, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
        TestAppContext, VisualTestContext,
    };

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, app| {
            window.refresh();
            window.draw(app).clear(app);
        });
    }

    fn width(cx: &mut VisualTestContext, id: &'static str) -> Pixels {
        cx.debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .size
            .width
    }

    fn drag(
        cx: &mut VisualTestContext,
        id: &'static str,
        dx: Pixels,
        check_preview: impl FnOnce(&mut VisualTestContext),
    ) {
        let grip = cx.debug_bounds(id).unwrap();
        // Grab off center. The panel must move by the pointer delta, not snap.
        let start = point(grip.left() + px(1.), grip.center().y);
        let end = point(start.x + dx, start.y);
        let modifiers = Modifiers::none();
        cx.simulate_mouse_move(start, None, modifiers);
        cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            point(start.x + dx / 2., start.y),
            MouseButton::Left,
            modifiers,
        );
        draw(cx);
        cx.simulate_mouse_move(end, MouseButton::Left, modifiers);
        draw(cx);
        check_preview(cx);
        cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
        draw(cx);
    }

    #[gpui::test]
    fn sidebar_widths_track_the_pointer_and_survive_a_narrow_window(cx: &mut TestAppContext) {
        let mut fixture = Harness::new();
        fixture.load();
        fixture.app.ui.show_sidebar = true;
        fixture.app.ui.show_discuss_panel = true;
        let services = fixture.services.clone();
        let spare = AppState::new(services.clone(), fixture.app.spawner.clone());
        let state = std::mem::replace(&mut fixture.app, spare);
        let (_wake, idle) = async_channel::bounded(1);
        let (_, jobs) = Spawner::inline();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            ReviewBuddyWindow::new(state, jobs, idle, false, window, cx)
        });
        cx.simulate_resize(size(px(1540.), px(800.)));
        draw(cx);

        assert_eq!(width(cx, "inbox-pane"), px(220.));
        assert_eq!(width(cx, "file-tree-pane"), px(246.));
        assert_eq!(width(cx, "discuss-surface"), px(340.));
        drag(cx, "inbox-resize", px(50.), |cx| {
            assert_eq!(width(cx, "inbox-pane"), px(270.));
            assert_eq!(services.settings().sidebar_widths.inbox, None);
        });
        drag(cx, "files-resize", px(70.), |cx| {
            assert_eq!(width(cx, "file-tree-pane"), px(316.));
            assert_eq!(services.settings().sidebar_widths.files, None);
        });
        drag(cx, "discuss-resize", px(-60.), |cx| {
            assert_eq!(width(cx, "discuss-surface"), px(400.));
            assert_eq!(services.settings().sidebar_widths.discuss, None);
        });
        let saved = SidebarWidths {
            inbox: Some(270),
            files: Some(316),
            discuss: Some(400),
        };
        services.flush_settings().unwrap();
        assert_eq!(services.store.load_settings().sidebar_widths, saved);

        cx.simulate_resize(size(px(680.), px(680.)));
        draw(cx);
        assert_eq!(width(cx, "discuss-surface"), px(680.));
        assert_eq!(services.settings().sidebar_widths, saved);
        cx.simulate_resize(size(px(1540.), px(800.)));
        draw(cx);
        for (pane, expected) in [
            ("inbox-pane", 270.),
            ("file-tree-pane", 316.),
            ("discuss-surface", 400.),
        ] {
            assert_eq!(width(cx, pane), px(expected));
        }

        drag(cx, "files-resize", px(400.), |cx| {
            assert!(width(cx, "diff-pane") >= px(340.));
            assert!(width(cx, "file-tree-pane") <= Sidebar::Files.max());
        });
        let grip = cx.debug_bounds("files-resize").unwrap().center();
        cx.simulate_mouse_move(grip, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: grip,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: grip,
            click_count: 2,
            ..Default::default()
        });
        draw(cx);
        assert_eq!(width(cx, "file-tree-pane"), px(246.));
        assert_eq!(services.settings().sidebar_widths.files, None);
        cx.simulate_keystrokes("right");
        draw(cx);
        assert_eq!(width(cx, "file-tree-pane"), px(262.));
        assert_eq!(services.settings().sidebar_widths.files, Some(262));
    }
}
