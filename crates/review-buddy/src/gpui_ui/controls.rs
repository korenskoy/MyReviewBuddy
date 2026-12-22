use std::{ops::Range, sync::OnceLock};

use gpui::{prelude::*, *};
use unicode_segmentation::UnicodeSegmentation;

use super::i18n::t;

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub bg: Rgba,
    pub panel: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub border: Rgba,
    pub accent: Rgba,
    pub danger: Rgba,
    pub hover: Rgba,
    pub selected: Rgba,
    primary: Rgba,
}

impl Palette {
    pub(super) fn success(self) -> Rgba {
        rgb(if self.bg.r < 0.5 { 0x80d89e } else { 0x187843 })
    }

    pub(crate) fn for_window(window: &Window) -> Self {
        static OVERRIDE: OnceLock<Option<bool>> = OnceLock::new();
        let dark =
            OVERRIDE.get_or_init(
                || match std::env::var("REVIEW_BUDDY_APPEARANCE").as_deref() {
                    Ok("dark") => Some(true),
                    Ok("light") => Some(false),
                    _ => None,
                },
            );
        Self::new(dark.unwrap_or(matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        )))
    }

    pub(super) fn new(dark: bool) -> Self {
        let [bg, panel, text, muted, border, accent, danger, hover, selected, primary] = if dark {
            [
                0x1e1f22, 0x26272b, 0xe9e9eb, 0xb0b1b8, 0x484a50, 0x83b6ff, 0xff9297, 0x393c44,
                0x293f5d, 0x165cae,
            ]
        } else {
            [
                0xffffff, 0xf6f7f9, 0x1e2025, 0x515661, 0xd7d9de, 0x005dbd, 0xa72331, 0xebedf2,
                0xe0edff, 0x005dbd,
            ]
        };
        Self {
            bg: rgb(bg),
            panel: rgb(panel),
            text: rgb(text),
            muted: rgb(muted),
            border: rgb(border),
            accent: rgb(accent),
            danger: rgb(danger),
            hover: rgb(hover),
            selected: rgb(selected),
            primary: rgb(primary),
        }
    }
}

pub(super) struct Tooltip(pub SharedString);

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(p.border)
            .bg(p.panel)
            .text_color(p.text)
            .text_xs()
            .max_w(window.viewport_size().width * 0.8)
            .child(self.0.clone())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ButtonKind {
    Normal,
    Primary,
    Selected,
}

pub(crate) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    palette: Palette,
) -> Stateful<Div> {
    let (background, border, text, hover) = match kind {
        ButtonKind::Normal => (palette.panel, palette.border, palette.text, palette.hover),
        ButtonKind::Selected => (
            palette.selected,
            palette.accent,
            palette.accent,
            palette.selected,
        ),
        ButtonKind::Primary => (
            palette.primary,
            palette.primary,
            rgb(0xffffff),
            rgb(0x074b99),
        ),
    };
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_center()
        .h(px(28.))
        .px(px(9.))
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(background)
        .text_color(text)
        .whitespace_nowrap()
        .hover(move |style| style.bg(hover))
        .focus(move |style| style.border_2().px(px(8.)).border_color(palette.accent))
        .child(label.into())
}

pub(super) fn web_link(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    url: &str,
    p: Palette,
) -> AnyElement {
    let text = text.into();
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return div().child(text).into_any_element();
    }
    let url = url.to_owned();
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .tab_index(0)
        .cursor_pointer()
        .text_color(p.accent)
        .hover(|style| style.underline())
        .focus(|style| style.underline())
        .child(text)
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Description,
    Summary,
    Check,
    CopyPath,
}

pub(super) fn icon(mark: Icon, color: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let at = |x, y| bounds.origin + point(px(x), px(y));
            let mut path = match mark {
                Icon::Summary => PathBuilder::fill(),
                _ => PathBuilder::stroke(px(1.35)),
            };
            match mark {
                Icon::Description => {
                    for (y, right) in [(3.5, 12.), (7., 12.), (10.5, 9.)] {
                        path.move_to(at(2., y));
                        path.line_to(at(right, y));
                    }
                }
                Icon::Summary => {
                    path.move_to(at(7., 1.5));
                    path.curve_to(at(12.5, 7.), at(8., 6.));
                    path.curve_to(at(7., 12.5), at(8., 8.));
                    path.curve_to(at(1.5, 7.), at(6., 8.));
                    path.curve_to(at(7., 1.5), at(6., 6.));
                    path.close();
                }
                Icon::Check => {
                    path.move_to(at(3.2, 7.));
                    path.line_to(at(5.8, 9.5));
                    path.line_to(at(10.8, 4.5));
                }
                Icon::CopyPath => {
                    path.move_to(at(1.75, 9.));
                    path.line_to(at(1.75, 1.75));
                    path.line_to(at(9., 1.75));
                    path.move_to(at(5., 5.));
                    path.line_to(at(12.25, 5.));
                    path.line_to(at(12.25, 12.25));
                    path.line_to(at(5., 12.25));
                    path.close();
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(14.))
    .flex_none()
}

pub(super) fn checkbox(
    id: impl Into<ElementId>,
    label: &'static str,
    checked: bool,
    p: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(23.))
        .px(px(5.))
        .rounded_sm()
        .border_1()
        .border_color(transparent_black())
        .text_color(p.text)
        .whitespace_nowrap()
        .hover(move |d| d.bg(p.hover))
        .focus(move |d| d.border_color(p.accent))
        .child(
            check_square(checked, p)
                .debug_selector(|| {
                    if checked { "checkbox-checked" } else { "checkbox-unchecked" }.into()
                }),
        )
        .child(label)
}

pub(super) fn check_square(checked: bool, p: Palette) -> Div {
    let border = if checked { p.primary.into() } else { Hsla::from(p.muted).opacity(0.7) };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.))
        .rounded(px(3.))
        .border_1()
        .border_color(border)
        .bg(if checked { p.primary } else { p.bg })
        .when(checked, |d| d.child(icon(Icon::Check, rgb(0xffffff))))
}

actions!(rb_input, [Copy, Cut, Paste, SelectAll, Submit]);

pub(crate) fn bind_keys(cx: &mut App) {
    let context = Some("ReviewBuddyInput");
    cx.bind_keys([
        KeyBinding::new("cmd-c", Copy, context),
        KeyBinding::new("cmd-x", Cut, context),
        KeyBinding::new("cmd-v", Paste, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("enter", Submit, context),
    ]);
}

pub(crate) fn edit_menu() -> Menu {
    Menu {
        name: t("Edit", "Правка").into(),
        disabled: false,
        items: vec![
            MenuItem::os_action(t("Cut", "Вырезать"), Cut, OsAction::Cut),
            MenuItem::os_action(t("Copy", "Копировать"), Copy, OsAction::Copy),
            MenuItem::os_action(t("Paste", "Вставить"), Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action(
                t("Select All", "Выбрать всё"),
                SelectAll,
                OsAction::SelectAll,
            ),
        ],
    }
}

pub(crate) enum TextInputEvent {
    Changed,
    Submit,
}

pub(crate) struct TextInput {
    value: String,
    placeholder: SharedString,
    focus: FocusHandle,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    masked: bool,
    dragging: bool,
    layout: Option<(ShapedLine, Bounds<Pixels>, Pixels)>,
}

impl TextInput {
    pub(crate) fn new(
        value: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        let value = single_line(&value.into());
        Self {
            anchor: value.len(),
            cursor: value.len(),
            value,
            placeholder: placeholder.into(),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            marked: None,
            masked: false,
            dragging: false,
            layout: None,
        }
    }

    pub(crate) fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub(crate) fn value(&self) -> &str {
        &self.value
    }

    pub(super) fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    pub(super) fn placeholder(&self) -> &str {
        self.placeholder.as_str()
    }

    pub(crate) fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    pub(crate) fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        let value = single_line(&value.into());
        if value != self.value {
            self.value = value;
            self.move_to(self.value.len(), false);
            self.marked = None;
            self.layout = None;
            cx.emit(TextInputEvent::Changed);
            cx.notify();
        }
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn move_to(&mut self, cursor: usize, extend: bool) {
        self.cursor = cursor;
        if !extend {
            self.anchor = cursor;
        }
    }

    fn previous(&self) -> usize {
        self.value[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.value[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    fn edit_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| utf8(&self.value, range.start)..utf8(&self.value, range.end))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }

    fn display_offset(&self, offset: usize) -> usize {
        if self.masked {
            self.value[..offset].encode_utf16().count() * '•'.len_utf8()
        } else {
            offset
        }
    }

    fn hit(&self, position: Point<Pixels>) -> usize {
        let Some((line, bounds, scroll)) = &self.layout else {
            return self.cursor;
        };
        let index = line.closest_index_for_x(position.x - bounds.left() + *scroll);
        if self.masked {
            utf8(&self.value, index / '•'.len_utf8())
        } else {
            index.min(self.value.len())
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let stroke = &event.keystroke;
        let range = self.selection();
        let extend = stroke.modifiers.shift;
        match stroke.key.as_str() {
            "left" => self.move_to(
                if stroke.modifiers.platform {
                    0
                } else if extend || range.is_empty() {
                    self.previous()
                } else {
                    range.start
                },
                extend,
            ),
            "right" => self.move_to(
                if stroke.modifiers.platform {
                    self.value.len()
                } else if extend || range.is_empty() {
                    self.next()
                } else {
                    range.end
                },
                extend,
            ),
            "home" => self.move_to(0, extend),
            "end" => self.move_to(self.value.len(), extend),
            "backspace" | "delete" => {
                if range.is_empty() {
                    self.move_to(
                        if stroke.key == "backspace" {
                            self.previous()
                        } else {
                            self.next()
                        },
                        true,
                    );
                }
                self.replace_text_in_range(None, "", window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn copy(&self, cx: &mut App) -> bool {
        let selection = self.selection();
        if self.masked || selection.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.value[selection].into()));
        true
    }
}

fn single_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

fn utf8(value: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (offset, ch) in value.char_indices() {
        if units >= utf16 {
            return offset;
        }
        units += ch.len_utf16();
    }
    value.len()
}

fn utf16(value: &str, range: Range<usize>) -> Range<usize> {
    let start = value[..range.start].encode_utf16().count();
    start..start + value[range].encode_utf16().count()
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = utf8(&self.value, range.start)..utf8(&self.value, range.end);
        let actual_range = utf16(&self.value, range.clone());
        let text = if self.masked {
            "•".repeat(actual_range.len())
        } else {
            self.value[range].into()
        };
        *actual = Some(actual_range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf16(&self.value, self.selection()),
            reversed: self.anchor > self.cursor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| utf16(&self.value, range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            cx.emit(TextInputEvent::Changed);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.edit_range(range);
        let text = single_line(text);
        let changed = self.value[range.clone()] != text || self.marked.is_some();
        let end = range.start + text.len();
        self.value.replace_range(range, &text);
        self.move_to(end, false);
        self.marked = None;
        if changed {
            cx.emit(TextInputEvent::Changed);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.edit_range(range);
        let text = single_line(text);
        let start = range.start;
        let end = start + text.len();
        self.value.replace_range(range, &text);
        self.marked = (!text.is_empty()).then_some(start..end);
        if let Some(selection) = selection {
            self.anchor = start + utf8(&text, selection.start);
            self.cursor = start + utf8(&text, selection.end);
        } else {
            self.move_to(end, false);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, bounds, scroll) = self.layout.as_ref()?;
        let x = |offset| {
            bounds.left() + line.x_for_index(self.display_offset(utf8(&self.value, offset)))
                - *scroll
        };
        Some(Bounds::from_corners(
            point(x(range.start), bounds.top()),
            point(x(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.value[..self.hit(point)].encode_utf16().count())
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window);
        let input = cx.entity();
        let painter = input.clone();
        let focus = self.focus.clone();
        let line = canvas(
            move |bounds, window, cx| {
                let input = painter.read(cx);
                let style = window.text_style();
                let text: SharedString = if input.value.is_empty() {
                    input.placeholder.clone()
                } else if input.masked {
                    "•".repeat(input.value.encode_utf16().count()).into()
                } else {
                    input.value.clone().into()
                };
                let run = TextRun {
                    len: text.len(),
                    font: style.font(),
                    color: if input.value.is_empty() {
                        palette.muted.into()
                    } else {
                        palette.text.into()
                    },
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(text, px(13.), &[run], None);
                let x = |byte| line.x_for_index(input.display_offset(byte));
                let caret = x(input.cursor);
                let old = input
                    .layout
                    .as_ref()
                    .map_or(px(0.), |(_, _, scroll)| *scroll);
                let visible = (bounds.size.width - px(2.)).max(px(1.));
                let scroll = old
                    .max(caret - visible)
                    .min(caret)
                    .min((line.width - visible).max(px(0.)));
                let range = input.selection();
                let highlight = (!range.is_empty()).then(|| (x(range.start), x(range.end)));
                let marked = input
                    .marked
                    .clone()
                    .map(|range| (x(range.start), x(range.end)));
                (line, scroll, caret, highlight, marked)
            },
            move |bounds, (line, scroll, caret, highlight, marked), window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, input.clone()), cx);
                let origin = bounds.origin - point(scroll, px(0.));
                let focused = focus.is_focused(window);
                if let Some((a, b)) = highlight.filter(|_| focused) {
                    window.paint_quad(fill(
                        Bounds::new(
                            origin + point(a.min(b), px(0.)),
                            size((b - a).abs(), bounds.size.height),
                        ),
                        palette.selected,
                    ));
                }
                let _ = line.paint(origin, bounds.size.height, TextAlign::Left, None, window, cx);
                if let Some((a, b)) = marked {
                    window.paint_quad(fill(
                        Bounds::new(
                            origin + point(a.min(b), bounds.size.height - px(1.)),
                            size((b - a).abs(), px(1.)),
                        ),
                        palette.accent,
                    ));
                }
                if focused && highlight.is_none() {
                    window.paint_quad(fill(
                        Bounds::new(
                            origin + point(caret, px(0.)),
                            size(px(1.5), bounds.size.height),
                        ),
                        palette.accent,
                    ));
                }
                input.update(cx, |input, _| input.layout = Some((line, bounds, scroll)));
            },
        )
        .w_full()
        .h(px(18.));

        div()
            .id("single-line-input")
            .key_context("ReviewBuddyInput")
            .track_focus(&self.focus)
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .h(px(30.))
            .px(px(7.))
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .bg(palette.bg)
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .focus(move |style| style.border_2().px(px(6.)).border_color(palette.accent))
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|input, _: &Submit, _, cx| {
                if input.marked.is_none() {
                    cx.emit(TextInputEvent::Submit);
                }
            }))
            .on_action(cx.listener(|input, _: &Copy, _, cx| {
                input.copy(cx);
            }))
            .on_action(cx.listener(|input, _: &Cut, window, cx| {
                if input.copy(cx) {
                    input.replace_text_in_range(None, "", window, cx);
                }
            }))
            .on_action(cx.listener(|input, _: &Paste, window, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    input.replace_text_in_range(None, &text, window, cx);
                }
            }))
            .on_action(cx.listener(|input, _: &SelectAll, _, cx| {
                input.anchor = 0;
                input.cursor = input.value.len();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|input, event: &MouseDownEvent, window, cx| {
                    input.focus.focus(window, cx);
                    input.dragging = true;
                    input.move_to(input.hit(event.position), event.modifiers.shift);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|input, event: &MouseMoveEvent, _, cx| {
                if input.dragging {
                    input.move_to(input.hit(event.position), true);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|input, _, _, _| input.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|input, _, _, _| input.dragging = false),
            )
            .child(line)
    }
}
