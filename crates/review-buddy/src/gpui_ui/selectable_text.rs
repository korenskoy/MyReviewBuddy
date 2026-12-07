use std::{any::TypeId, cell::RefCell, ops::Range, rc::Rc};

use gpui::{prelude::*, *};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use super::controls::{Copy, Palette};

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "selectable_text_tests.rs"]
mod tests;

const CONTEXT: &str = "ReviewSelectableText";
const COPY: &str = if cfg!(target_os = "macos") {
    "cmd-c"
} else {
    "ctrl-c"
};

#[cfg(all(test, feature = "gpui-test-support"))]
thread_local! {
    static MEASURE_PAINT_OVERFLOW: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, feature = "gpui-test-support"))]
pub(super) fn paint_overflow_count(draw: impl FnOnce()) -> usize {
    MEASURE_PAINT_OVERFLOW.set(Some(0));
    draw();
    MEASURE_PAINT_OVERFLOW.replace(None).unwrap()
}

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(COPY, Copy, Some(CONTEXT))]);
}

pub(super) type Link = (Range<usize>, String);

/// One clipboard document, assembled in the same order as its rendered text parts.
#[derive(Default)]
pub(super) struct Document {
    text: String,
    frame: Rc<Frame>,
}

#[derive(Default)]
struct Frame {
    hits: RefCell<Vec<Hit>>,
    selection: RefCell<Range<usize>>,
}

impl Document {
    pub(super) fn part(
        &mut self,
        separator: &str,
        text: SharedString,
        styled: StyledText,
        links: Vec<Link>,
        palette: Palette,
    ) -> AnyElement {
        if text.is_empty() {
            return styled.into_any_element();
        }
        if !self.text.is_empty() {
            self.text.push_str(separator);
        }
        let start = self.text.len();
        self.text.push_str(&text);
        let mut color: Hsla = palette.accent.into();
        color.a = 0.30;
        Part {
            layout: styled.layout().clone(),
            styled,
            text,
            start,
            links: links.into(),
            frame: self.frame.clone(),
            color,
        }
        .into_any_element()
    }

    pub(super) fn finish(self, id: impl Into<SharedString>, child: Div) -> AnyElement {
        let id = id.into();
        Scope {
            id: ElementId::Name(id.clone()),
            child: child.debug_selector(|| id.to_string()).into_any_element(),
            text: self.text.into(),
            frame: self.frame,
        }
        .into_any_element()
    }
}

struct State {
    text: SharedString,
    focus: FocusHandle,
    selection: Range<usize>,
    drag: Option<Drag>,
}

struct Drag {
    origin: Point<Pixels>,
    anchor: usize,
    link: Option<(usize, usize, String)>,
    moved: bool,
}

impl Drag {
    fn extend(&mut self, pos: Point<Pixels>, index: usize) -> Range<usize> {
        let delta = pos - self.origin;
        self.moved |= delta.x.abs().max(delta.y.abs()) >= px(3.) || index != self.anchor;
        self.anchor.min(index)..self.anchor.max(index)
    }
}

struct Scope {
    id: ElementId,
    child: AnyElement,
    text: SharedString,
    frame: Rc<Frame>,
}

impl IntoElement for Scope {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Scope {
    type RequestLayoutState = ();
    type PrepaintState = Rc<RefCell<State>>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state =
            window.with_element_state(id.unwrap(), |state: Option<Self::PrepaintState>, _| {
                let state = state.unwrap_or_else(|| {
                    Rc::new(RefCell::new(State {
                        text: self.text.clone(),
                        focus: cx.focus_handle(),
                        selection: 0..0,
                        drag: None,
                    }))
                });
                (state.clone(), state)
            });
        {
            let mut state = state.borrow_mut();
            if state.text != self.text || !state.focus.is_focused(window) {
                state.text = self.text.clone();
                state.selection = 0..0;
                state.drag = None;
            }
            *self.frame.selection.borrow_mut() = state.selection.clone();
            window.set_focus_handle(&state.focus, cx);
        }
        self.frame.hits.borrow_mut().clear();
        self.child.prepaint(window, cx);
        #[cfg(all(test, feature = "gpui-test-support"))]
        MEASURE_PAINT_OVERFLOW.with(|count| {
            if let Some(n) = count.get() {
                let overflows = self
                    .frame
                    .hits
                    .borrow()
                    .iter()
                    .filter(|hit| {
                        let last = hit.text.char_indices().next_back().map(|(i, _)| i);
                        last.and_then(|i| hit.layout.position_for_index(i))
                            .is_some_and(|p| {
                                let bottom = hit.hitbox.bounds.bottom().min(_bounds.bottom());
                                p.y + hit.layout.line_height() > bottom + px(1.)
                            })
                    })
                    .count();
                count.set(Some(n + overflows));
            }
        });
        state
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.set_key_context(KeyContext::parse(CONTEXT).unwrap());
        window.on_action(TypeId::of::<Copy>(), {
            let state = state.clone();
            move |_, phase, window, cx| {
                let state = state.borrow();
                if phase == DispatchPhase::Bubble && state.focus.is_focused(window) {
                    if let Some(text) = state
                        .text
                        .get(state.selection.clone())
                        .filter(|s| !s.is_empty())
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                        cx.stop_propagation();
                    }
                }
            }
        });
        if !self.frame.hits.borrow().is_empty() || state.borrow().drag.is_some() {
            mouse_events(window, state, &self.frame);
        }
        self.child.paint(window, cx);
    }
}

fn mouse_events(window: &mut Window, state: &Rc<RefCell<State>>, frame: &Rc<Frame>) {
    let (active, geometry) = (state.clone(), frame.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
            return;
        }
        let hits = geometry.hits.borrow();
        let Some(hit) = hits.iter().rev().find(|hit| hit.hitbox.is_hovered(window)) else {
            return;
        };
        let anchor = hit.index(event.position);
        let mut state = active.borrow_mut();
        state.selection = anchor..anchor;
        state.drag = Some(Drag {
            origin: event.position,
            anchor,
            link: hit
                .link(event.position)
                .map(|i| (hit.start, i, hit.links[i].1.clone())),
            moved: false,
        });
        window.focus(&state.focus);
        window.prevent_default();
        cx.stop_propagation();
        window.refresh();
    });

    let (active, geometry) = (state.clone(), frame.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let mut state = active.borrow_mut();
        if event.pressed_button != Some(MouseButton::Left) {
            state.drag = None;
            return;
        }
        let Some(drag) = state.drag.as_mut() else {
            return;
        };
        if let Some(index) = geometry.nearest_index(event.position) {
            let range = drag.extend(event.position, index);
            if range != state.selection {
                state.selection = range;
                window.refresh();
            }
        }
    });

    let (active, geometry) = (state.clone(), frame.clone());
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        let mut state = active.borrow_mut();
        let Some(mut drag) = state.drag.take() else {
            return;
        };
        if let Some(index) = geometry.nearest_index(event.position) {
            state.selection = drag.extend(event.position, index);
        }
        if let Some((start, link, url)) = drag.link.filter(|_| !drag.moved) {
            let hits = geometry.hits.borrow();
            if let Some(hit) = hits
                .iter()
                .find(|hit| hit.start == start && hit.hitbox.is_hovered(window))
            {
                if hit.link(event.position) == Some(link) && hit.links[link].1 == url {
                    cx.open_url(&url);
                }
            }
        }
        window.refresh();
    });
}

impl Frame {
    fn nearest_index(&self, pos: Point<Pixels>) -> Option<usize> {
        self.hits
            .borrow()
            .iter()
            .min_by(|a, b| {
                let distance = |hit: &Hit| {
                    let bounds = hit.visible();
                    let dy = (bounds.top() - pos.y)
                        .max(pos.y - bounds.bottom())
                        .max(px(0.));
                    let dx = (bounds.left() - pos.x)
                        .max(pos.x - bounds.right())
                        .max(px(0.));
                    (dy, dx)
                };
                distance(a).partial_cmp(&distance(b)).unwrap()
            })
            .map(|hit| hit.index(pos))
    }
}

struct Hit {
    hitbox: Hitbox,
    layout: TextLayout,
    text: SharedString,
    start: usize,
    links: Rc<[Link]>,
}

impl Hit {
    fn visible(&self) -> Bounds<Pixels> {
        self.hitbox
            .bounds
            .intersect(&self.hitbox.content_mask.bounds)
    }

    fn link(&self, pos: Point<Pixels>) -> Option<usize> {
        let index = self.layout.index_for_position(pos).ok()?;
        self.links
            .iter()
            .position(|(range, _)| range.contains(&index))
    }

    fn index(&self, mut pos: Point<Pixels>) -> usize {
        let visible = self.visible();
        // Clamp at a scroll mask, but leave gaps between blocks outside the text bounds.
        if visible.top() > self.hitbox.top() {
            pos.y = pos.y.max(visible.top());
        }
        if visible.bottom() < self.hitbox.bottom() {
            pos.y = pos.y.min((visible.bottom() - px(0.01)).max(visible.top()));
        }
        let index = self.layout.index_for_position(pos);
        let raw = index.unwrap_or_else(|i| i).min(self.text.len());
        let mut cursor = GraphemeCursor::new(raw, self.text.len(), true);
        let start = if cursor.is_boundary(&self.text, 0).unwrap() {
            raw
        } else {
            cursor.prev_boundary(&self.text, 0).unwrap().unwrap_or(0)
        };
        self.start
            + if index.is_ok() {
                snap_to_grapheme(&self.layout, &self.text, start, pos)
            } else {
                start
            }
    }
}

fn snap_to_grapheme(layout: &TextLayout, text: &str, start: usize, pos: Point<Pixels>) -> usize {
    let Some(grapheme) = text[start..].graphemes(true).next() else {
        return start;
    };
    let end = start + grapheme.len();
    let (Some(left), Some(right)) = (
        layout.position_for_index(start),
        layout.position_for_index(end),
    ) else {
        return start;
    };
    let height = layout.line_height();
    if pos.y < left.y || pos.y >= right.y + height {
        return start;
    }
    // At a soft wrap, GPUI returns the position at the end of the preceding row.
    let left_x = if pos.y >= left.y + height {
        layout.bounds().left()
    } else {
        left.x
    };
    if pos.x - left_x > right.x - pos.x {
        end
    } else {
        start
    }
}

struct Part {
    styled: StyledText,
    layout: TextLayout,
    text: SharedString,
    start: usize,
    links: Rc<[Link]>,
    frame: Rc<Frame>,
    color: Hsla,
}

impl IntoElement for Part {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Part {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(None, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        self.styled
            .prepaint(None, inspector, bounds, state, window, cx);
        let visible = bounds.intersect(&window.content_mask().bounds);
        if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
            return None;
        }
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.frame.hits.borrow_mut().push(Hit {
            hitbox: hitbox.clone(),
            layout: self.layout.clone(),
            text: self.text.clone(),
            start: self.start,
            links: self.links.clone(),
        });
        Some(hitbox)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.styled
            .paint(None, inspector, bounds, state, &mut (), window, cx);
        let Some(hitbox) = hitbox else { return };
        let mut cursor = CursorStyle::IBeam;
        if !self.links.is_empty() {
            let hitbox = hitbox.clone();
            let layout = self.layout.clone();
            let links = self.links.clone();
            let cursor_at = move |pos| {
                if layout
                    .index_for_position(pos)
                    .ok()
                    .is_some_and(|i| links.iter().any(|(range, _)| range.contains(&i)))
                {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::IBeam
                }
            };
            cursor = cursor_at(window.mouse_position());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && hitbox.is_hovered(window)
                    && cursor_at(event.position) != cursor
                {
                    window.refresh();
                }
            });
        }
        window.set_cursor_style(cursor, hitbox);
        let selection = self.frame.selection.borrow();
        let start = selection.start.saturating_sub(self.start);
        let end = selection
            .end
            .saturating_sub(self.start)
            .min(self.text.len());
        if start < end {
            self.paint_selection(start..end, window);
        }
    }
}

impl Part {
    fn paint_selection(&self, selected: Range<usize>, window: &mut Window) {
        let height = self.layout.line_height();
        let mut line_start = self.text[..selected.start].rfind('\n').map_or(0, |i| i + 1);
        while line_start < selected.end {
            let Some(line) = self.layout.line_layout_for_index(line_start) else {
                break;
            };
            let Some(origin) = self.layout.position_for_index(line_start) else {
                break;
            };
            let mut row_start = 0;
            let mut start_x = px(0.);
            let mut y = origin.y;
            let wraps = line.wrap_boundaries().iter().map(|wrap| {
                let glyph = &line.runs()[wrap.run_ix].glyphs[wrap.glyph_ix];
                (glyph.index, glyph.position.x)
            });
            let tail_width = line.position_for_index(line.len(), height).unwrap().x;
            for (row_end, wrap_x) in wraps.chain([(line.len(), Pixels::MAX)]) {
                let start = selected.start.saturating_sub(line_start).max(row_start);
                let end = (selected.end - line_start).min(row_end);
                if start < end
                    && y + height > window.content_mask().bounds.top()
                    && y < window.content_mask().bounds.bottom()
                {
                    let left = if start == row_start {
                        px(0.)
                    } else {
                        line.position_for_index(start, height).unwrap().x
                    };
                    let right = if end != row_end {
                        line.position_for_index(end, height).unwrap().x
                    } else if row_end == line.len() {
                        tail_width
                    } else {
                        wrap_x - start_x
                    };
                    window.paint_quad(fill(
                        Bounds::new(point(origin.x + left, y), size(right - left, height)),
                        self.color,
                    ));
                }
                row_start = row_end;
                start_x = wrap_x;
                y += height;
            }
            line_start += line.len() + 1;
        }
    }
}
