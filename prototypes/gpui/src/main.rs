mod bench;

use std::sync::Arc;
use std::time::Instant;

use gpui::{prelude::*, *};
use review_buddy_core::{
    diff::{
        layout::{DiffLayout, DiffLayoutOptions, DiffViewMode, RowKind},
        parser::UnifiedDiffParser,
    },
    support::synthetic::{Shape, SyntheticDiff},
    DiffSide, LineKind,
};

const WIDTH: f32 = 1280.;
const HEIGHT: f32 = 760.;
const SIDEBAR: f32 = 254.;
const SCROLLBAR: f32 = 12.;
const ROW: f32 = 22.;
const FILE_ROW: f32 = 43.;

actions!(review, [Tab, BackTab, Quit]);

struct FilesChanged {
    layouts: [DiffLayout; 2],
    mode: usize,
    file: usize,
    files: UniformListScrollHandle,
    diff: UniformListScrollHandle,
    file_focus: FocusHandle,
    diff_focus: FocusHandle,
    mode_focus: [FocusHandle; 2],
    horizontal: Pixels,
    code_width: Pixels,
    bench: Option<bench::Run>,
}

fn prepare() -> ([DiffLayout; 2], bench::Preparation) {
    let began = Instant::now();
    let text = SyntheticDiff::make(Shape::HUGE);
    let fixture = began.elapsed();
    let began = Instant::now();
    let diff = Arc::new(UnifiedDiffParser::parse_bytes(text.into_bytes()));
    let parse = began.elapsed();
    let layouts = [DiffViewMode::Unified, DiffViewMode::Split]
        .map(|mode| DiffLayout::new(Arc::clone(&diff), DiffLayoutOptions::with_mode(mode)));
    let both_modes = began.elapsed();
    (
        layouts,
        bench::Preparation {
            fixture,
            parse,
            both_modes,
        },
    )
}

impl FilesChanged {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        output: Option<std::path::PathBuf>,
        cpu_only: bool,
    ) -> Self {
        let (layouts, clocks) = prepare();
        let diff = &layouts[0].diff;
        // The fixture is ASCII. Menlo at 12 pt advances about 7.23 pt per column.
        let code_width = px(diff
            .files
            .iter()
            .flat_map(|f| &f.lines)
            .map(|line| line.text_length)
            .max()
            .unwrap_or(0) as f32
            * 7.24
            + 12.);
        let file_focus = cx.focus_handle().tab_index(3).tab_stop(true);
        window.focus(&file_focus, cx);

        let bench = output.map(|path| {
            let run = bench::Run::new(path, clocks, cpu_only);
            if !run.cpu_only {
                cx.on_next_frame(window, Self::bench_step);
            }
            run
        });

        Self {
            layouts,
            mode: 0,
            file: 0,
            files: UniformListScrollHandle::new(),
            diff: UniformListScrollHandle::new(),
            file_focus,
            diff_focus: cx.focus_handle().tab_index(4).tab_stop(true),
            mode_focus: [1, 2].map(|index| cx.focus_handle().tab_index(index).tab_stop(true)),
            horizontal: px(0.),
            code_width,
            bench,
        }
    }

    fn layout(&self) -> &DiffLayout {
        &self.layouts[self.mode]
    }

    fn top_row(&self) -> usize {
        let scroll = self.diff.0.borrow();
        scroll.deferred_scroll_to_item.map_or_else(
            || (-scroll.base_handle.offset().y / px(ROW)).floor() as usize,
            |pending| pending.item_index,
        )
    }

    fn jump(&mut self, file: usize) {
        let row = self
            .layout()
            .file_header_row(file)
            .expect("fixture file is visible");
        self.diff.scroll_to_item_strict(row, ScrollStrategy::Top);
        self.horizontal = px(0.);
    }

    fn set_mode(&mut self, mode: usize) {
        if self.mode == mode {
            return;
        }
        let row = self.layout().rows[self.top_row().min(self.layout().row_count() - 1)];
        let file = row.file as usize;
        let lines = &self.layout().diff.files[file].lines;
        let anchor = match row.kind {
            RowKind::Line | RowKind::Pair => [
                (
                    DiffSide::Right,
                    if row.kind == RowKind::Pair {
                        row.b
                    } else {
                        row.a
                    },
                ),
                (DiffSide::Left, row.a),
            ]
            .into_iter()
            .find_map(|(side, index)| {
                let number = lines.get(index as usize)?.line_number(side);
                (number > 0).then_some((side, number))
            }),
            _ => None,
        };
        self.mode = mode;
        let layout = self.layout();
        let target = anchor
            .and_then(|(side, number)| layout.row(file, side, i64::from(number)))
            .or_else(|| {
                (row.kind == RowKind::HunkHeader)
                    .then(|| {
                        layout.row_range_for_file(file).find(|&i| {
                            layout.rows[i].kind == RowKind::HunkHeader && layout.rows[i].a == row.a
                        })
                    })
                    .flatten()
            })
            .unwrap_or(layout.file_start_row[file]);
        self.diff.scroll_to_item_strict(target, ScrollStrategy::Top);
        self.horizontal = px(0.);
    }

    fn scroll_pixels(&self, dy: Pixels) {
        let base = &self.diff.0.borrow().base_handle;
        let y = (base.offset().y + dy).clamp(-base.max_offset().y, px(0.));
        base.set_offset(point(px(0.), y));
    }

    fn pan_code(&mut self, dx: Pixels, window: &Window) {
        let width = window.viewport_size().width - px(SIDEBAR + SCROLLBAR);
        let numbers = if self.mode == 0 { 103. } else { 63. };
        let lane = width / (1 + self.mode) as f32 - px(numbers);
        self.horizontal =
            (self.horizontal + dx).clamp(px(0.), (self.code_width - lane).max(px(0.)));
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.file_focus.is_focused(window) {
            let file = self.layout().file_index_for_row(self.top_row());
            let last = self.layout().diff.files.len() - 1;
            let file = match key {
                "up" => file.saturating_sub(1),
                "down" => (file + 1).min(last),
                "pageup" => file.saturating_sub(15),
                "pagedown" => (file + 15).min(last),
                "home" => 0,
                "end" => last,
                "enter" | "space" => file,
                _ => return,
            };
            self.jump(file);
        } else if self.diff_focus.is_focused(window) {
            let page = self.diff.0.borrow().base_handle.bounds().size.height - px(ROW);
            match key {
                "up" => self.scroll_pixels(px(ROW)),
                "down" => self.scroll_pixels(px(-ROW)),
                "pageup" => self.scroll_pixels(page),
                "pagedown" | "space" => self.scroll_pixels(-page),
                "home" => self.diff.scroll_to_item_strict(0, ScrollStrategy::Top),
                "end" => self
                    .diff
                    .scroll_to_item_strict(self.layout().row_count() - 1, ScrollStrategy::Bottom),
                "left" => self.pan_code(px(-48.), window),
                "right" => self.pan_code(px(48.), window),
                _ => return,
            }
        } else if let Some(mode) = self.mode_focus.iter().position(|f| f.is_focused(window)) {
            let mode = match key {
                "enter" | "space" => mode,
                "left" => 0,
                "right" => 1,
                _ => return,
            };
            window.focus(&self.mode_focus[mode], cx);
            self.set_mode(mode);
        } else {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
    }

    fn file_row(&self, ix: usize, p: Palette, active: bool, cx: &Context<Self>) -> Stateful<Div> {
        let path = self.layout().diff.files[ix].path();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let active_row = self.file == ix;
        div()
            .id(ix)
            .h(px(FILE_ROW))
            .w_full()
            .px(px(6.))
            .py(px(2.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, win, cx| {
                win.focus(&this.file_focus, cx);
                this.jump(ix);
                cx.notify();
            }))
            .child(
                div()
                    .size_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.))
                    .px(px(9.))
                    .rounded(px(6.))
                    .when(active_row, |d| {
                        d.bg(rgb(if active { p.selected } else { p.inactive }))
                    })
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .when(active_row && active, |d| {
                                d.text_color(rgb(p.selection_text))
                            })
                            .truncate()
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(p.muted))
                            .truncate()
                            .child(dir.to_owned()),
                    ),
            )
            .when(!active_row, |d| d.hover(move |d| d.bg(rgb(p.hover))))
    }

    fn diff_row(&self, ix: usize, p: Palette) -> Div {
        let layout = self.layout();
        let row = layout.rows[ix];
        let f = row.file as usize;
        let file = &layout.diff.files[f];
        let base = div()
            .h(px(ROW))
            .w_full()
            .flex()
            .items_center()
            .overflow_hidden();
        match row.kind {
            RowKind::FileHeader => base
                .px(px(12.))
                .bg(rgb(p.toolbar))
                .border_t_1()
                .border_color(rgb(p.rule))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(file.path().to_owned()),
            RowKind::HunkHeader => base
                .px(px(12.))
                .bg(rgb(p.hunk))
                .font_family("Menlo")
                .text_size(px(11.))
                .text_color(rgb(p.hunk_text))
                .child(file.hunks[row.a as usize].header_text()),
            RowKind::Line => base.child(self.lane(f, row.a, None, p)),
            RowKind::Pair => base
                .child(self.lane(f, row.a, Some(DiffSide::Left), p))
                .child(
                    self.lane(f, row.b, Some(DiffSide::Right), p)
                        .border_l_1()
                        .border_color(rgb(p.rule)),
                ),
            RowKind::Placeholder => base
                .px(px(12.))
                .text_color(rgb(p.muted))
                .child("No text diff"),
            _ => base,
        }
    }

    fn lane(&self, file: usize, ix: i32, side: Option<DiffSide>, p: Palette) -> Div {
        let mut lane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .bg(rgb(p.paper))
            .font_family("Menlo")
            .text_size(px(12.))
            .line_height(px(ROW));
        if ix < 0 {
            return lane.bg(rgb(p.gutter));
        }
        let data = &self.layout().diff;
        let line = data.files[file].lines[ix as usize];
        let (sign, bg, gutter, ink) = match line.kind {
            LineKind::Addition => ("+", p.add, p.add_gutter, p.add_text),
            LineKind::Deletion => ("−", p.del, p.del_gutter, p.del_text),
            LineKind::NoNewline => ("\\", p.paper, p.gutter, p.muted),
            LineKind::Context => ("", p.paper, p.gutter, p.muted),
        };
        let number = |n: i32| {
            div()
                .w(px(40.))
                .flex_shrink_0()
                .pr(px(6.))
                .text_right()
                .child(if n > 0 { n.to_string() } else { String::new() })
        };
        let mut margin = div()
            .h_full()
            .flex()
            .flex_shrink_0()
            .bg(rgb(gutter))
            .text_color(rgb(p.muted));
        if side != Some(DiffSide::Right) {
            margin = margin.child(number(line.old_line));
        }
        if side != Some(DiffSide::Left) {
            margin = margin.child(number(line.new_line));
        }
        lane = lane.bg(rgb(bg)).child(margin);
        lane.child(
            div()
                .w(px(19.))
                .flex_shrink_0()
                .text_center()
                .text_color(rgb(ink))
                .font_weight(FontWeight::BOLD)
                .child(sign),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .relative()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(
                    div()
                        .absolute()
                        .left(-self.horizontal)
                        .top(px(0.))
                        .w(self.code_width)
                        .child(data.text(file, ix as usize).to_owned()),
                ),
        )
    }

    fn mode_button(&self, index: usize, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let selected = self.mode == index;
        div()
            .id(("mode", index))
            .track_focus(&self.mode_focus[index])
            .h(px(25.))
            .w(px(70.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .border_1()
            .border_color(rgb(if selected { p.rule } else { p.segment }))
            .text_size(px(12.))
            .when(selected, |d| {
                d.bg(rgb(p.paper)).font_weight(FontWeight::SEMIBOLD)
            })
            .when(!selected, |d| {
                d.text_color(rgb(p.muted))
                    .hover(move |d| d.bg(rgb(p.hover)))
            })
            .focus(move |d| d.border_color(rgb(p.accent)))
            .cursor_pointer()
            .child(["Unified", "Split"][index])
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.mode_focus[index], cx);
                this.set_mode(index);
                cx.notify();
            }))
    }
}

impl Render for FilesChanged {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stamp = self
            .bench
            .as_ref()
            .map(|run| (Instant::now(), run.paint.clone()));
        let p = if matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ) {
            Palette::DARK
        } else {
            Palette::LIGHT
        };
        let file = self.layout().file_index_for_row(self.top_row());
        if self.file != file {
            self.file = file;
            self.files.scroll_to_item(file, ScrollStrategy::Top);
        }
        let file_active = self.file_focus.is_focused(window);
        self.pan_code(px(0.), window);
        let selected_path = self.layout().diff.files[file].path().to_owned();
        let file_list = uniform_list(
            "files",
            self.layout().diff.files.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                if let Some(run) = &this.bench {
                    run.visible_files.set(range.clone());
                }
                range
                    .map(|ix| this.file_row(ix, p, file_active, cx))
                    .collect()
            }),
        )
        .track_scroll(&self.files)
        .size_full();
        let diff_list = uniform_list(
            "diff",
            self.layout().row_count(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                if let Some(run) = &this.bench {
                    run.visible_diff.set(range.clone());
                }
                range.map(|ix| this.diff_row(ix, p)).collect()
            }),
        )
        .track_scroll(&self.diff)
        .size_full();

        div()
            .id("files-changed")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.paper))
            .text_color(rgb(p.text))
            .text_size(px(13.))
            .on_action(|_: &Tab, w, cx| w.focus_next(cx))
            .on_action(|_: &BackTab, w, cx| w.focus_prev(cx))
            .on_key_down(cx.listener(Self::key))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .h(px(42.))
                    .items_center()
                    .justify_between()
                    .px(px(15.))
                    .bg(rgb(p.toolbar))
                    .border_b_1()
                    .border_color(rgb(p.rule))
                    .child(div().text_color(rgb(p.muted)).child("2,000 files"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .p(px(2.))
                            .gap(px(1.))
                            .bg(rgb(p.segment))
                            .rounded(px(7.))
                            .child(self.mode_button(0, p, cx))
                            .child(self.mode_button(1, p, cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("file-pane")
                            .track_focus(&self.file_focus)
                            .w(px(SIDEBAR))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .overflow_hidden()
                            .bg(rgb(p.sidebar))
                            .border_r_1()
                            .border_color(rgb(p.rule))
                            .focus(move |d| d.border_color(rgb(p.accent)))
                            .child(div().flex_1().min_w_0().h_full().child(file_list))
                            .child(scrollbar("file-scrollbar", &self.files, FILE_ROW, p)),
                    )
                    .child(
                        div()
                            .id("diff-pane")
                            .track_focus(&self.diff_focus)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .border_1()
                            .border_color(rgb(p.paper))
                            .focus(move |d| d.border_color(rgb(p.accent)))
                            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                                let delta = event.delta.pixel_delta(px(ROW));
                                if delta.x.abs() > delta.y.abs() {
                                    this.pan_code(-delta.x, window);
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .h(px(33.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .px(px(12.))
                                    .border_b_1()
                                    .border_color(rgb(p.rule))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(selected_path),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .child(div().flex_1().min_w_0().h_full().child(diff_list))
                                    .child(scrollbar("diff-scrollbar", &self.diff, ROW, p)),
                            ),
                    ),
            )
            .children(stamp.map(|(start, paint)| {
                div()
                    .absolute()
                    .bottom(px(0.))
                    .right(px(0.))
                    .size(px(1.))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |_, _, _, _| paint.set(Some(start.elapsed())),
                        )
                        .size_full(),
                    )
            }))
    }
}

fn scrollbar(
    id: &'static str,
    handle: &UniformListScrollHandle,
    item_height: f32,
    p: Palette,
) -> Stateful<Div> {
    let scroll = handle.0.borrow().base_handle.clone();
    let drag = scroll.clone();
    let paint = scroll.clone();
    let position = move |base: &ScrollHandle, y: Pixels, window: &mut Window| {
        let bounds = base.bounds();
        let limit = base.max_offset().y;
        let thumb = thumb_height(bounds.size.height, limit);
        let fraction = (y - bounds.top() - thumb / 2.) / (bounds.size.height - thumb).max(px(1.));
        base.set_offset(point(px(0.), -limit * fraction.clamp(0., 1.)));
        window.refresh();
    };
    div()
        .id(id)
        .w(px(SCROLLBAR))
        .h_full()
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, move |event, window, _| {
            position(&scroll, event.position.y, window)
        })
        .on_mouse_move(move |event, window, _| {
            if event.dragging() {
                position(&drag, event.position.y, window);
            }
        })
        .on_scroll({
            let scroll = handle.0.borrow().base_handle.clone();
            move |event, window, _| {
                let delta = event.delta.pixel_delta(px(item_height));
                let y = (scroll.offset().y + delta.y).clamp(-scroll.max_offset().y, px(0.));
                scroll.set_offset(point(px(0.), y));
                window.refresh();
            }
        })
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let limit = paint.max_offset().y;
                    if limit > px(0.) {
                        let height = thumb_height(bounds.size.height, limit);
                        let top = bounds.top()
                            + (bounds.size.height - height) * (-paint.offset().y / limit);
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    point(bounds.left() + px(3.), top),
                                    size(px(5.), height),
                                ),
                                rgb(p.thumb),
                            )
                            .corner_radii(px(2.5)),
                        );
                    }
                },
            )
            .size_full(),
        )
}

fn thumb_height(view: Pixels, limit: Pixels) -> Pixels {
    (view * (view / (view + limit))).max(px(24.)).min(view)
}

#[derive(Clone, Copy)]
struct Palette {
    paper: u32,
    text: u32,
    muted: u32,
    toolbar: u32,
    sidebar: u32,
    rule: u32,
    segment: u32,
    hover: u32,
    selected: u32,
    inactive: u32,
    selection_text: u32,
    accent: u32,
    thumb: u32,
    gutter: u32,
    hunk: u32,
    hunk_text: u32,
    add: u32,
    add_gutter: u32,
    add_text: u32,
    del: u32,
    del_gutter: u32,
    del_text: u32,
}

impl Palette {
    const LIGHT: Self = Self {
        paper: 0xffffff,
        text: 0x202731,
        muted: 0x515e6e,
        toolbar: 0xf6f7fa,
        sidebar: 0xf6f7f9,
        rule: 0xd8dee6,
        segment: 0xe7eaf0,
        hover: 0xeceff4,
        selected: 0xd9e9ff,
        inactive: 0xe4e9f1,
        selection_text: 0x174d92,
        accent: 0x2376d5,
        thumb: 0x9ca8b7,
        gutter: 0xf6f8fa,
        hunk: 0xecf3fb,
        hunk_text: 0x395575,
        add: 0xeaf7ee,
        add_gutter: 0xd9efdf,
        add_text: 0x176039,
        del: 0xffeff0,
        del_gutter: 0xf9dcdf,
        del_text: 0x9b2939,
    };
    const DARK: Self = Self {
        paper: 0x1b1e24,
        text: 0xe6eaf0,
        muted: 0xa6b3c2,
        toolbar: 0x242830,
        sidebar: 0x22262d,
        rule: 0x383f4a,
        segment: 0x333943,
        hover: 0x2d3540,
        selected: 0x244674,
        inactive: 0x343e4c,
        selection_text: 0xd2e6ff,
        accent: 0x80b9ff,
        thumb: 0x647488,
        gutter: 0x222730,
        hunk: 0x26374d,
        hunk_text: 0xaecbf0,
        add: 0x1e3329,
        add_gutter: 0x234333,
        add_text: 0x96e0aa,
        del: 0x39272c,
        del_gutter: 0x4c2b33,
        del_text: 0xffb3bc,
    };
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mut last_split = false;
    let mut verify_window = false;
    let mut cpu_only = false;
    let output = match args.next() {
        None => None,
        Some(arg) if arg == "--bench" || arg == "--bench-cpu" => {
            cpu_only = arg == "--bench-cpu";
            Some(
                args.next()
                    .expect("Benchmark requires an output path")
                    .into(),
            )
        }
        Some(arg) if arg == "--last-split" => {
            last_split = true;
            None
        }
        Some(arg) if arg == "--verify-window" => {
            verify_window = true;
            None
        }
        _ => {
            panic!("Usage: review-buddy-gpui [--bench report.txt | --bench-cpu report.txt | --last-split | --verify-window]")
        }
    };
    assert!(args.next().is_none(), "Unexpected argument");
    if output.is_some() && !cpu_only {
        // GPUI stops its display link while the window is occluded.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(45));
            eprintln!(
                "Benchmark timed out. GPUI needs a visible window on an awake, unlocked display."
            );
            std::process::exit(2);
        });
    }
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", Tab, None),
            KeyBinding::new("shift-tab", BackTab, None),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(820.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Files changed".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut view = FilesChanged::new(window, cx, output, cpu_only);
                    if last_split {
                        view.set_mode(1);
                        view.jump(view.layout().diff.files.len() - 1);
                    }
                    view
                })
            },
        );
        cx.spawn(async move |cx| {
            let handle = opening.await.expect("Open Files changed window");
            cx.update(|cx| {
                cx.activate(true);
                if verify_window || cpu_only {
                    cx.defer(move |cx| {
                        let handle: AnyWindowHandle = handle.into();
                        handle
                            .update(cx, |root, window, cx| {
                                let root =
                                    root.downcast::<FilesChanged>().expect("Files changed root");
                                if cpu_only {
                                    while root.update(cx, |view, _| view.advance_bench(window)) {
                                        window.refresh();
                                        window.draw(cx).clear(cx);
                                    }
                                } else {
                                    verify_native_window(root, window, cx);
                                }
                                cx.quit();
                            })
                            .expect("Use native window");
                    });
                }
            });
        })
        .detach();
    });
}

// Draws scenes on the real GPUI window without using display-link cadence.
fn verify_native_window(root: Entity<FilesChanged>, window: &mut Window, cx: &mut App) {
    let press = |key: &'static str, window: &mut Window, cx: &mut App| {
        assert!(
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx),
            "Unhandled {key}"
        );
        window.draw(cx).clear(cx);
    };
    let assert_file = |file, cx: &App| {
        let view = root.read(cx);
        assert_eq!(view.top_row(), view.layout().file_start_row[file]);
        assert_eq!(view.file, file);
        let side = view.files.0.borrow();
        let top = (-side.base_handle.offset().y / px(FILE_ROW)).floor() as usize;
        let bottom = ((-side.base_handle.offset().y + side.base_handle.bounds().size.height)
            / px(FILE_ROW))
        .ceil() as usize;
        assert!(
            (top..bottom).contains(&file),
            "active file is not visible in list"
        );
    };
    let assert_end = |cx: &App| {
        let view = root.read(cx);
        let scroll = view.diff.0.borrow();
        assert_eq!(view.file, 1999);
        assert_eq!(
            scroll.base_handle.offset().y,
            -scroll.base_handle.max_offset().y
        );
        assert!(view
            .layout()
            .rows
            .last()
            .is_some_and(|row| row.file == 1999));
    };
    assert_file(0, cx);
    press("end", window, cx);
    assert_file(1999, cx);
    press("home", window, cx);
    assert_file(0, cx);
    press("tab", window, cx);
    press("down", window, cx);
    assert_eq!(root.read(cx).top_row(), 1);
    press("end", window, cx);
    assert_end(cx);
    press("tab", window, cx);
    press("right", window, cx);
    assert_eq!(root.read(cx).mode, 1);
    assert_eq!(root.read(cx).file, 1999);
    for mode in [1, 0] {
        for file in [0, 1000, 1999] {
            root.update(cx, |view, cx| {
                view.set_mode(mode);
                view.jump(file);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            assert_file(file, cx);
        }
        window.focus(&root.read(cx).diff_focus.clone(), cx);
        window.draw(cx).clear(cx);
        press("end", window, cx);
        assert_end(cx);
    }
    let viewport = window.viewport_size();
    println!("PASS: native GPUI scene layout at {:.0}x{:.0} pt (scale {}). Verified keyboard navigation, both modes, first/middle/last jumps and both final rows.",
        f32::from(viewport.width), f32::from(viewport.height), window.scale_factor());
    if let Some(rss) = bench::rss_kib() {
        println!("Static scene-check RSS: {rss} KiB (not display-link benchmark RSS).");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn huge_fixture_exposes_every_file_in_both_modes() {
        let ([unified, split], clocks) = prepare();
        assert_eq!(unified.diff.files.len(), 2_000);
        assert_eq!(
            unified
                .diff
                .files
                .iter()
                .map(|f| f.lines.len())
                .sum::<usize>(),
            200_000
        );
        assert_eq!(unified.row_count(), 212_000);
        assert_eq!(split.row_count(), 162_000);
        for (layout, kind) in [(&unified, RowKind::Line), (&split, RowKind::Pair)] {
            for file in 0..layout.diff.files.len() {
                let rows = &layout.rows[layout.row_range_for_file(file)];
                assert_eq!(rows[0].kind, RowKind::FileHeader);
                assert!(rows.iter().any(|row| row.kind == kind));
            }
            assert_eq!(layout.rows.last().unwrap().file, 1999);
        }
        println!(
            "fixture_ms={:.2} parse_ms={:.2} prepare_both_modes_ms={:.2}",
            clocks.fixture.as_secs_f64() * 1000.,
            clocks.parse.as_secs_f64() * 1000.,
            clocks.both_modes.as_secs_f64() * 1000.
        );
    }
}
