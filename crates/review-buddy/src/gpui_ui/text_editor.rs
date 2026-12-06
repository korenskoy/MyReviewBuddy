use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, App, Bounds, ClipboardItem, Context,
    CursorStyle, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, GlobalElementId, InspectorElementId, IntoElement, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, Style, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use unicode_segmentation::UnicodeSegmentation;

use super::controls::{Copy, Cut, Palette, Paste, SelectAll};

actions!(
    review_editor,
    [
        NewLine,
        Submit,
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        LineStart,
        LineEnd,
        SelectLineStart,
        SelectLineEnd,
        DocumentStart,
        DocumentEnd,
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextEditorEvent {
    Changed,
    Submit,
}

pub(crate) struct TextEditor {
    text: String,
    caret: usize,
    anchor: usize,
    marked: Option<Range<usize>>,
    // Keep platform preedit out of the store until the IME commits it.
    composition_base: Option<String>,
    prompt: Option<(&'static str, u8)>,
    focus: FocusHandle,
    submit_enabled: bool,
    read_only: bool,
    dragging: bool,
    reveal_caret: bool,
    scroll: Pixels,
    layout: Option<EditorLayout>,
}

impl EventEmitter<TextEditorEvent> for TextEditor {}

impl TextEditor {
    pub(crate) fn new(value: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let text = value.into();
        let caret = text.len();
        Self {
            text,
            caret,
            anchor: caret,
            marked: None,
            composition_base: None,
            prompt: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            submit_enabled: false,
            read_only: false,
            dragging: false,
            reveal_caret: true,
            scroll: px(0.),
            layout: None,
        }
    }

    pub(crate) fn with_prompt(mut self, placeholder: &'static str, rows: u8) -> Self {
        self.prompt = Some((placeholder, rows));
        self
    }

    pub(crate) fn set_placeholder(&mut self, placeholder: &'static str, cx: &mut Context<Self>) {
        if let Some((current, _)) = &mut self.prompt {
            if *current != placeholder {
                *current = placeholder;
                cx.notify();
            }
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn placeholder(&self) -> Option<&'static str> {
        self.prompt.map(|(placeholder, _)| placeholder)
    }

    pub(crate) fn bind_keys(cx: &mut App) {
        const SCOPE: Option<&str> = Some("ReviewTextEditor");
        let (submit, all, copy, cut, paste) = if cfg!(target_os = "macos") {
            ("cmd-enter", "cmd-a", "cmd-c", "cmd-x", "cmd-v")
        } else {
            ("ctrl-enter", "ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v")
        };
        cx.bind_keys([
            KeyBinding::new("enter", NewLine, SCOPE),
            KeyBinding::new(submit, Submit, SCOPE),
            KeyBinding::new("backspace", Backspace, SCOPE),
            KeyBinding::new("delete", Delete, SCOPE),
            KeyBinding::new("left", Left, SCOPE),
            KeyBinding::new("right", Right, SCOPE),
            KeyBinding::new("up", Up, SCOPE),
            KeyBinding::new("down", Down, SCOPE),
            KeyBinding::new("shift-left", SelectLeft, SCOPE),
            KeyBinding::new("shift-right", SelectRight, SCOPE),
            KeyBinding::new("shift-up", SelectUp, SCOPE),
            KeyBinding::new("shift-down", SelectDown, SCOPE),
            KeyBinding::new("home", LineStart, SCOPE),
            KeyBinding::new("end", LineEnd, SCOPE),
            KeyBinding::new("shift-home", SelectLineStart, SCOPE),
            KeyBinding::new("shift-end", SelectLineEnd, SCOPE),
            KeyBinding::new("cmd-left", LineStart, SCOPE),
            KeyBinding::new("cmd-right", LineEnd, SCOPE),
            KeyBinding::new("cmd-shift-left", SelectLineStart, SCOPE),
            KeyBinding::new("cmd-shift-right", SelectLineEnd, SCOPE),
            KeyBinding::new("cmd-up", DocumentStart, SCOPE),
            KeyBinding::new("cmd-down", DocumentEnd, SCOPE),
            KeyBinding::new("ctrl-home", DocumentStart, SCOPE),
            KeyBinding::new("ctrl-end", DocumentEnd, SCOPE),
            KeyBinding::new(all, SelectAll, SCOPE),
            KeyBinding::new(copy, Copy, SCOPE),
            KeyBinding::new(cut, Cut, SCOPE),
            KeyBinding::new(paste, Paste, SCOPE),
        ]);
    }

    pub(crate) fn value(&self) -> &str {
        self.composition_base.as_deref().unwrap_or(&self.text)
    }

    pub(crate) fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let value = value.into();
        if self.value() != value {
            self.text = value;
            self.marked = None;
            self.composition_base = None;
            self.move_to(self.text.len(), false, cx);
        }
    }

    pub(crate) fn set_submit_enabled(&mut self, enabled: bool, _cx: &mut Context<Self>) {
        self.submit_enabled = enabled;
    }

    pub(crate) fn focus(&self, window: &mut Window, _: &App) {
        self.focus.focus(window);
    }

    pub(crate) fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            cx.notify();
        }
    }

    pub(crate) fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, text, window, cx);
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn move_to(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        // A layout may be from the previous frame. Clamp before slicing the current text.
        self.caret = self.text.floor_char_boundary(index.min(self.text.len()));
        if !extend {
            self.anchor = self.caret;
        }
        self.reveal_caret = true;
        cx.notify();
    }

    fn adjacent(&self, right: bool) -> usize {
        let boundaries = self.text.grapheme_indices(true).map(|(i, _)| i);
        if right {
            boundaries.chain([self.text.len()]).find(|i| *i > self.caret).unwrap_or(self.text.len())
        } else {
            boundaries.take_while(|i| *i < self.caret).last().unwrap_or(0)
        }
    }

    fn move_sideways(&mut self, right: bool, extend: bool, cx: &mut Context<Self>) {
        let selection = self.selection();
        let index = if !extend && !selection.is_empty() {
            if right {
                selection.end
            } else {
                selection.start
            }
        } else {
            self.adjacent(right)
        };
        self.move_to(index, extend, cx);
    }

    fn move_vertically(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else { return };
        let pos = layout.position(self.caret);
        let step = if down { layout.row } else { -layout.row };
        self.move_to(layout.index(point(pos.x, pos.y + step + layout.row / 2.)), extend, cx);
    }

    fn line_edge(&mut self, end: bool, extend: bool, cx: &mut Context<Self>) {
        let index = if end {
            self.text[self.caret..].find('\n').map_or(self.text.len(), |i| self.caret + i)
        } else {
            self.text[..self.caret].rfind('\n').map_or(0, |i| i + 1)
        };
        self.move_to(index, extend, cx);
    }

    fn erase(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selection().is_empty() && self.marked.is_none() {
            self.anchor = self.adjacent(right);
        }
        self.insert("", window, cx);
    }

    fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        let selection = self.selection();
        if selection.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.text[selection].to_owned()));
        true
    }

    fn index_at(&self, p: Point<Pixels>) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        Some(layout.index(p - layout.origin()))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        if let Some(index) = self.index_at(event.position) {
            self.move_to(index, event.modifiers.shift, cx);
            self.dragging = true;
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            if let Some(index) = self.index_at(event.position) {
                self.move_to(index, true, cx);
            }
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), text);
        self.move_to(range.start + text.len(), false, cx);
    }

    fn edit_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| utf16_range(&self.text, range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }
}

impl Focusable for TextEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window);
        div()
            .key_context("ReviewTextEditor")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .debug_selector(|| "review-text-editor".into())
            .relative()
            .w_full()
            .min_w_0()
            .flex_none()
            .overflow_hidden()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .focus(move |style| style.border_color(palette.accent))
            .bg(palette.bg)
            .text_color(palette.text)
            .text_sm()
            .p(px(8.))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, _, cx| {
                if let Some(layout) = &this.layout {
                    let next = (this.scroll - e.delta.pixel_delta(layout.row).y)
                        .clamp(px(0.), layout.max_scroll());
                    if next != this.scroll {
                        this.scroll = next;
                        this.reveal_caret = false;
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &NewLine, w, cx| this.insert("\n", w, cx)))
            .on_action(cx.listener(|this, _: &Submit, _, cx| {
                if this.submit_enabled && !this.read_only && this.composition_base.is_none() {
                    cx.emit(TextEditorEvent::Submit);
                }
            }))
            .on_action(cx.listener(|this, _: &Backspace, w, cx| this.erase(false, w, cx)))
            .on_action(cx.listener(|this, _: &Delete, w, cx| this.erase(true, w, cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.move_sideways(false, false, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.move_sideways(true, false, cx)))
            .on_action(
                cx.listener(|this, _: &SelectLeft, _, cx| this.move_sideways(false, true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectRight, _, cx| this.move_sideways(true, true, cx)),
            )
            .on_action(cx.listener(|this, _: &Up, _, cx| this.move_vertically(false, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.move_vertically(true, false, cx)))
            .on_action(
                cx.listener(|this, _: &SelectUp, _, cx| this.move_vertically(false, true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectDown, _, cx| this.move_vertically(true, true, cx)),
            )
            .on_action(cx.listener(|this, _: &LineStart, _, cx| this.line_edge(false, false, cx)))
            .on_action(cx.listener(|this, _: &LineEnd, _, cx| this.line_edge(true, false, cx)))
            .on_action(
                cx.listener(|this, _: &SelectLineStart, _, cx| this.line_edge(false, true, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectLineEnd, _, cx| this.line_edge(true, true, cx)))
            .on_action(cx.listener(|this, _: &DocumentStart, _, cx| this.move_to(0, false, cx)))
            .on_action(
                cx.listener(|this, _: &DocumentEnd, _, cx| {
                    this.move_to(this.text.len(), false, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.anchor = 0;
                this.move_to(this.text.len(), true, cx);
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                this.copy_selection(cx);
            }))
            .on_action(cx.listener(|this, _: &Cut, w, cx| {
                if !this.read_only && this.copy_selection(cx) {
                    this.insert("", w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Paste, w, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    this.insert(&text, w, cx);
                }
            }))
            .children(
                self.prompt
                    .filter(|_| self.text.is_empty() && self.composition_base.is_none())
                    .map(|(placeholder, _)| {
                        div()
                            .absolute()
                            .top(px(9.))
                            .left(px(11.))
                            .debug_selector(|| "review-text-editor-placeholder".into())
                            .text_color(palette.muted)
                            .child(placeholder)
                    }),
            )
            .child(EditorSurface { editor: cx.entity(), palette })
    }
}

fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let offset = |want| {
        let mut units = 0;
        for (byte, ch) in text.char_indices() {
            if units >= want {
                return byte;
            }
            units += ch.len_utf16();
        }
        text.len()
    };
    offset(range.start)..offset(range.end.max(range.start))
}

impl EntityInputHandler for TextEditor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = utf16_range(&self.text, range);
        *adjusted = Some(self.to_utf16(range.clone()));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        (!self.read_only || ignore_disabled).then(|| UTF16Selection {
            range: self.to_utf16(self.selection()),
            reversed: self.caret < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        if self.composition_base.take().is_some_and(|before| before != self.text) {
            cx.emit(TextEditorEvent::Changed);
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = self.edit_range(range);
        let changed = self.text[range.clone()] != *text;
        let composing = self.composition_base.is_some();
        self.replace(range, text, cx);
        if composing {
            self.unmark_text(window, cx);
        } else if changed {
            cx.emit(TextEditorEvent::Changed);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let range = self.edit_range(range);
        if self.composition_base.is_none() {
            self.composition_base = Some(self.text.clone());
        }
        self.replace(range.clone(), text, cx);
        self.marked = Some(range.start..range.start + text.len());
        if let Some(selection) = selection {
            let selection = utf16_range(text, selection);
            self.anchor = range.start + selection.start;
            self.move_to(range.start + selection.end, true, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = utf16_range(&self.text, range);
        let start = layout.position(range.start);
        let end = layout.position(range.end);
        let width = if start.y == end.y { (end.x - start.x).max(px(1.)) } else { px(1.) };
        Some(Bounds::new(layout.origin() + start, size(width, layout.row)))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let i = self.text.floor_char_boundary(self.index_at(point)?.min(self.text.len()));
        Some(self.text[..i].encode_utf16().count())
    }
}

impl TextEditor {
    fn to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.text[..range.start].encode_utf16().count()
            ..self.text[..range.end].encode_utf16().count()
    }
}

struct EditorSurface {
    editor: Entity<TextEditor>,
    palette: Palette,
}

struct EditorLine {
    start: usize,
    y: Pixels,
    shaped: WrappedLine,
}

struct EditorLayout {
    bounds: Bounds<Pixels>,
    row: Pixels,
    lines: Vec<EditorLine>,
    height: Pixels,
    scroll: Pixels,
}

impl EditorLayout {
    fn origin(&self) -> Point<Pixels> {
        self.bounds.origin - point(px(0.), self.scroll)
    }
    fn max_scroll(&self) -> Pixels {
        (self.height - self.bounds.size.height).max(px(0.))
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let line =
            &self.lines[self.lines.partition_point(|line| line.start <= index).saturating_sub(1)];
        let local = (index - line.start).min(line.shaped.len());
        for (i, boundary) in line.shaped.wrap_boundaries().iter().enumerate() {
            if line.shaped.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index == local {
                return point(px(0.), line.y + self.row * (i + 1) as f32);
            }
        }
        line.shaped.position_for_index(local, self.row).unwrap_or_default() + point(px(0.), line.y)
    }

    fn index(&self, pos: Point<Pixels>) -> usize {
        if pos.y < px(0.) {
            return 0;
        }
        let line =
            &self.lines[self.lines.partition_point(|line| line.y <= pos.y).saturating_sub(1)];
        if pos.y >= self.height {
            return line.start + line.shaped.len();
        }
        let pos = pos - point(px(0.), line.y);
        let index =
            line.shaped.closest_index_for_position(pos, self.row).unwrap_or_else(|edge| edge);
        line.start + index
    }
}

impl IntoElement for EditorSurface {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for EditorSurface {
    type RequestLayoutState = ();
    type PrepaintState = Option<EditorLayout>;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let rows = self.editor.read(cx).prompt.map_or(6, |(_, rows)| rows);
        style.size.height = (window.line_height() * f32::from(rows)).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<EditorLayout> {
        let editor = self.editor.read(cx);
        let style = window.text_style();
        let selection = editor.selection();
        let mut edges = vec![0, editor.text.len(), selection.start, selection.end];
        if let Some(mark) = &editor.marked {
            edges.extend([mark.start, mark.end]);
        }
        edges.sort_unstable();
        edges.dedup();
        let runs: Vec<_> = edges
            .windows(2)
            .map(|edge| TextRun {
                len: edge[1] - edge[0],
                font: style.font(),
                color: style.color,
                background_color: selection.contains(&edge[0]).then(|| {
                    let mut color: gpui::Hsla = self.palette.accent.into();
                    color.a = 0.25;
                    color
                }),
                underline: editor.marked.as_ref().filter(|mark| mark.contains(&edge[0])).map(
                    |_| UnderlineStyle { color: Some(style.color), thickness: px(1.), wavy: false },
                ),
                strikethrough: None,
            })
            .collect();
        let row = window.line_height();
        let width = (bounds.size.width - px(2.)).max(px(1.));
        let mut start = 0;
        let mut height = px(0.);
        let lines = window
            .text_system()
            .shape_text(
                editor.text.clone().into(),
                style.font_size.to_pixels(window.rem_size()),
                &runs,
                Some(width),
                None,
            )
            .ok()?
            .into_iter()
            .map(|shaped| {
                let line = EditorLine { start, y: height, shaped };
                start += line.shaped.len() + 1;
                height += row * (line.shaped.wrap_boundaries().len() + 1) as f32;
                line
            })
            .collect();
        let mut layout = EditorLayout { bounds, row, height, lines, scroll: editor.scroll };
        if editor.reveal_caret {
            let y = layout.position(editor.caret).y;
            layout.scroll = layout.scroll.clamp(y + row - bounds.size.height, y);
        }
        layout.scroll = layout.scroll.clamp(px(0.), layout.max_scroll());
        Some(layout)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        layout: &mut Option<EditorLayout>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(layout) = layout.take() else { return };
        let editor = self.editor.read(cx);
        let focused = editor.focus.is_focused(window);
        let editable = !editor.read_only;
        let caret = layout.position(editor.caret);
        let selection = editor.selection();
        if editable {
            window.handle_input(
                &editor.focus,
                ElementInputHandler::new(bounds, self.editor.clone()),
                cx,
            );
        }
        let origin = layout.origin();
        let mask = window.content_mask();
        window.with_content_mask(
            Some(gpui::ContentMask { bounds: mask.bounds.intersect(&bounds) }),
            |window| {
                let last = layout.lines.len().saturating_sub(1);
                for (i, line) in layout.lines.iter().enumerate() {
                    let pos = origin + point(px(0.), line.y);
                    let line_end =
                        pos.y + layout.row * (line.shaped.wrap_boundaries().len() + 1) as f32;
                    if line_end <= bounds.top() {
                        continue;
                    }
                    if pos.y >= bounds.bottom() {
                        break;
                    }
                    let end = line.start + line.shaped.len();
                    if i < last && selection.contains(&end) {
                        let mut color: gpui::Hsla = self.palette.accent.into();
                        color.a = 0.25;
                        window.paint_quad(fill(
                            Bounds::new(origin + layout.position(end), size(px(5.), layout.row)),
                            color,
                        ));
                    }
                    let _ = line.shaped.paint_background(
                        pos,
                        layout.row,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    let _ = line.shaped.paint(pos, layout.row, TextAlign::Left, None, window, cx);
                }
                if focused && editable {
                    window.paint_quad(fill(
                        Bounds::new(origin + caret, size(px(1.5), layout.row)),
                        self.palette.accent,
                    ));
                }
            },
        );
        self.editor.update(cx, |editor, _| {
            editor.scroll = layout.scroll;
            editor.reveal_caret = false;
            editor.layout = Some(layout);
        });
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    struct EditorFixture(Entity<TextEditor>);

    impl Render for EditorFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(160.)).child(self.0.clone())
        }
    }

    #[gpui::test]
    fn editor_wraps_scrolls_copies_and_commits_unicode(cx: &mut TestAppContext) {
        cx.update(TextEditor::bind_keys);
        let (view, cx) = cx
            .add_window_view(|_, cx| EditorFixture(cx.new(|cx| TextEditor::new("e\u{301}👨‍👩‍👦", cx))));
        let editor = view.read_with(cx, |view, _| view.0.clone());
        cx.update(|window, app| {
            editor.read(app).focus(window, app);
            window.draw(app).clear();
        });
        cx.simulate_keystrokes("backspace");
        editor.read_with(cx, |editor, _| assert_eq!(editor.value(), "e\u{301}"));
        cx.simulate_keystrokes("backspace");
        editor.read_with(cx, |editor, _| assert_eq!(editor.value(), ""));

        cx.update(|window, app| {
            editor.update(app, |editor, cx| {
                editor.set_value("🧪\n尾", cx);
                editor.replace_and_mark_text_in_range(Some(3..3), "あ😀", Some(1..3), window, cx);
                assert_eq!(editor.value(), "🧪\n尾");
                assert_eq!(editor.marked_text_range(window, cx), Some(3..6));
                assert_eq!(editor.selected_text_range(false, window, cx).unwrap().range, 4..6);
                editor.replace_text_in_range(None, "確定", window, cx);
                assert_eq!(editor.value(), "🧪\n確定尾");
                editor.set_value("", cx);
            });
        });

        let pasted = format!("{}\nlast\n", "long word ".repeat(35));
        cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(pasted.clone())));
        let command = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        cx.simulate_keystrokes(&format!("{command}-v"));
        cx.update(|window, app| window.draw(app).clear());
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.value(), pasted);
            assert!(editor.layout.as_ref().unwrap().lines[0].shaped.wrap_boundaries().len() > 1);
            assert!(editor.scroll > px(0.));
        });
        cx.simulate_keystrokes(&format!("{command}-a {command}-c"));
        cx.update(|_, app| {
            assert_eq!(
                app.read_from_clipboard().and_then(|item| item.text()).as_deref(),
                Some(pasted.as_str())
            )
        });
    }
}
