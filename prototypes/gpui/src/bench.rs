use std::{
    cell::Cell,
    collections::BTreeMap,
    fmt::Write,
    ops::Range,
    path::PathBuf,
    process::Command,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{px, Context, ScrollStrategy, Window};
use review_buddy_core::diff::layout::RowKind;

use crate::FilesChanged;

const WARMUP: usize = 30;

#[derive(Clone, Copy)]
enum Step {
    Scroll(&'static str, f32),
    Jump(usize),
    Toggle(usize),
    End,
}

pub struct Preparation {
    pub fixture: Duration,
    pub parse: Duration,
    pub both_modes: Duration,
}

pub struct Run {
    pub cpu_only: bool,
    path: PathBuf,
    steps: Vec<Step>,
    next: usize,
    previous: Option<(Step, Instant, usize, usize)>,
    pub paint: Rc<Cell<Option<Duration>>>,
    pub visible_diff: Rc<Cell<Range<usize>>>,
    pub visible_files: Rc<Cell<Range<usize>>>,
    samples: BTreeMap<&'static str, Vec<(Duration, Duration)>>,
    clocks: Preparation,
}

impl Run {
    pub fn new(path: PathBuf, clocks: Preparation, cpu_only: bool) -> Self {
        let mut steps = Vec::new();
        steps.extend([Step::Scroll("", 60.); WARMUP]);
        steps.extend([Step::Scroll("smooth_unified_60pt", 60.); 180]);
        steps.extend([Step::Scroll("fast_unified_900pt", 900.); 120]);
        for _ in 0..4 {
            steps.extend([Step::Jump(0), Step::Jump(1000), Step::Jump(1999)]);
        }
        for _ in 0..6 {
            steps.extend([Step::Toggle(1), Step::Toggle(0)]);
        }
        steps.extend([Step::Toggle(1), Step::Jump(0)]);
        steps.extend([Step::Scroll("", 60.); WARMUP]);
        steps.extend([Step::Scroll("smooth_split_60pt", 60.); 180]);
        steps.extend([Step::Scroll("fast_split_900pt", 900.); 120]);
        for _ in 0..4 {
            steps.extend([Step::Jump(0), Step::Jump(1000), Step::Jump(1999)]);
        }
        steps.extend([Step::End, Step::Toggle(0), Step::End]);
        Self {
            cpu_only,
            path,
            steps,
            next: 0,
            previous: None,
            paint: Rc::default(),
            visible_diff: Rc::default(),
            visible_files: Rc::default(),
            samples: BTreeMap::new(),
            clocks,
        }
    }

    fn finish(&self, view: &FilesChanged, window: &Window) {
        let mut report = String::new();
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let diff = &view.layout().diff;
        assert_eq!(diff.files.len(), 2000);
        let lines: usize = diff.files.iter().map(|f| f.lines.len()).sum();
        assert_eq!(lines, 200_000);
        writeln!(
            report,
            "files={} diff_lines={lines} unified_rows={} split_rows={}",
            diff.files.len(),
            view.layouts[0].row_count(),
            view.layouts[1].row_count()
        )
        .unwrap();
        writeln!(report, "viewport={:.0}x{:.0}pt scale={scale} fixture_ms={:.2} parse_ms={:.2} prepare_both_modes_ms={:.2}",
            f32::from(viewport.width), f32::from(viewport.height),
            ms(self.clocks.fixture), ms(self.clocks.parse), ms(self.clocks.both_modes)).unwrap();
        let rss = rss_kib();
        writeln!(
            report,
            "end_rss_KiB={}",
            rss.map_or_else(|| "unavailable".into(), |n| n.to_string())
        )
        .unwrap();
        let driver = if self.cpu_only {
            "Native GPUI Window::draw, no display-link or presentation. No cadence samples."
        } else {
            "Native GPUI display-link callbacks. Interval = callback → next callback."
        };
        writeln!(
            report,
            "{driver} CPU = root render entry → last paint sentinel. Not GPU time."
        )
        .unwrap();
        for (phase, samples) in &self.samples {
            let stats = |which: fn(&(Duration, Duration)) -> Duration| {
                let mut values: Vec<_> = samples.iter().map(which).collect();
                values.sort_unstable();
                let at = |pct: usize| ms(values[(pct * values.len()).div_ceil(100) - 1]);
                (at(50), at(95))
            };
            write!(report, "{phase} n={}", samples.len()).unwrap();
            if !self.cpu_only {
                let (p50, p95) = stats(|x| x.0);
                write!(report, " interval_ms={p50:.2}/{p95:.2}").unwrap();
            }
            let (p50, p95) = stats(|x| x.1);
            writeln!(report, " cpu_ms={p50:.2}/{p95:.2} (p50/p95)").unwrap();
        }
        writeln!(report, "PASS: first, middle and last file headers and visible code in both modes. Last row intersected the viewport in both modes.").unwrap();
        std::fs::write(&self.path, &report).expect("Write benchmark report");
        print!("{report}");
    }
}

impl FilesChanged {
    pub fn bench_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.advance_bench(window) {
            cx.on_next_frame(window, Self::bench_step);
            cx.notify();
        } else {
            cx.quit();
        }
    }

    pub fn advance_bench(&mut self, window: &Window) -> bool {
        let now = Instant::now();
        let mut run = self.bench.take().expect("benchmark is active");
        if let Some((step, began, expected_file, previous_top)) = run.previous {
            let paint = run.paint.take().expect("expected actual window paint");
            let visible = run.visible_diff.take();
            let files = run.visible_files.take();
            assert!(
                (1..=90).contains(&visible.len()),
                "unexpected diff viewport {visible:?}"
            );
            assert!(
                (1..=50).contains(&files.len()),
                "unexpected file viewport {files:?}"
            );
            let mode = ["unified", "split"][self.mode];
            let phase = match step {
                Step::Scroll(phase, amount) => {
                    let advance = visible.start.saturating_sub(previous_top);
                    let nominal = amount / crate::ROW;
                    assert!(
                        advance == nominal.floor() as usize || advance == nominal.ceil() as usize,
                        "window scrolled {advance} rows for a {amount} pt step"
                    );
                    phase
                }
                Step::Jump(file) => {
                    let header = self.layout().file_start_row[file];
                    assert_eq!(visible.start, header, "window did not scroll to the header");
                    assert!(
                        files.contains(&file),
                        "active file is out of the sidebar viewport"
                    );
                    let kind = if self.mode == 0 {
                        RowKind::Line
                    } else {
                        RowKind::Pair
                    };
                    assert!(self.layout().rows[visible.clone()]
                        .iter()
                        .any(|r| r.kind == kind && r.file as usize == file));
                    if mode == "unified" {
                        "jump_unified"
                    } else {
                        "jump_split"
                    }
                }
                Step::Toggle(mode) => {
                    assert_eq!(self.mode, mode);
                    assert_eq!(
                        self.layout().file_index_for_row(visible.start),
                        expected_file
                    );
                    let kind = if mode == 0 {
                        RowKind::Line
                    } else {
                        RowKind::Pair
                    };
                    assert!(self.layout().rows[visible].iter().any(|r| r.kind == kind));
                    "toggle"
                }
                Step::End => {
                    assert_eq!(visible.end, self.layout().row_count());
                    assert!(self.layout().rows[visible].iter().all(|r| r.file == 1999));
                    ""
                }
            };
            if !phase.is_empty() {
                run.samples
                    .entry(phase)
                    .or_default()
                    .push((now.duration_since(began), paint));
            }
        }

        let Some(&step) = run.steps.get(run.next) else {
            run.finish(self, window);
            return false;
        };
        let previous_top = self.top_row();
        let expected_file = self.layout().file_index_for_row(previous_top);
        match step {
            Step::Scroll(_, amount) => self.scroll_pixels(px(-amount)),
            Step::Jump(file) => self.jump(file),
            Step::Toggle(mode) => self.set_mode(mode),
            Step::End => self
                .diff
                .scroll_to_item_strict(self.layout().row_count() - 1, ScrollStrategy::Bottom),
        }
        run.next += 1;
        run.previous = Some((step, now, expected_file, previous_top));
        self.bench = Some(run);
        true
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

pub fn rss_kib() -> Option<u64> {
    Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .filter(|result| result.status.success())
        .and_then(|result| {
            String::from_utf8_lossy(&result.stdout)
                .trim()
                .parse::<u64>()
                .ok()
        })
}
