# Review Buddy · Files changed (GPUI)

Local macOS experiment from Review Buddy v0.6.0 (`bc7e283`). The prototype does not open a repository or contact GitHub or AI services. It opens one window with the same deterministic `Shape::HUGE` fixture as the app. It has its own Cargo workspace and lockfile.

## Run on Apple Silicon

From the repository root, with Rust and Xcode installed:

```sh
cargo run --locked --release --manifest-path prototypes/gpui/Cargo.toml
# Open Split at File1999.swift
cargo run --locked --release --manifest-path prototypes/gpui/Cargo.toml -- --last-split
```

- Click a file to jump to its diff. You can scroll or drag either vertical scrollbar.
- Tab and Shift-Tab move focus. In the file list, use ↑/↓, Page Up/Down, or Home/End. In the diff, Home/End reach the first/last row.
- Activate Unified or Split with Return/Space. In the diff, use ←/→ or horizontal trackpad scrolling to pan code while keeping the line numbers fixed.

The source uses the official [Zed GPUI 0.3.0 crate](https://docs.rs/crate/gpui/0.3.0). The `gpui_platform` crate’s `runtime_shaders` feature compiles its Metal shaders at runtime. The default build-time shader compiler was unavailable to the build subprocess on this Mac, even though `xcrun metal --version` worked outside the sandbox. No Xcode or system settings were changed.

## Reproduce the checks

```sh
mkdir -p prototypes/gpui/artifacts
cargo test --locked --release --manifest-path prototypes/gpui/Cargo.toml -- --nocapture
cargo build --locked --release --manifest-path prototypes/gpui/Cargo.toml
prototypes/gpui/target/release/review-buddy-gpui --verify-window
prototypes/gpui/target/release/review-buddy-gpui --bench-cpu prototypes/gpui/artifacts/gpui-huge-cpu.txt
prototypes/gpui/target/release/review-buddy-gpui --bench prototypes/gpui/artifacts/gpui-huge.txt
cargo build --locked --release -p review-buddy
target/release/review-buddy --synthetic huge --perf-run prototypes/gpui/artifacts/egui-huge.json
prototypes/gpui/package.sh
```

Run the two window benchmarks separately. Keep the display awake and the window unobscured. The GPUI benchmark exits after the run or times out after 45 seconds. The package script creates a local ad hoc signed .app and ZIP, without notarizing or publishing them.

The GPUI run drives the virtualized lists on real window callbacks. It requests 180 smooth scroll frames at 60 pt and 120 fast scroll frames at 900 pt per mode, 25 jumps, and 14 mode switches. It asserts the expected scroll progress, file headers, visible code, and final row. **Interval** measures one window callback to the next. **CPU** measures root render entry to a paint marker after the lists. It excludes scene finalization, presentation and GPU time. End RSS is the process's `ps` sample in KiB. The existing egui benchmark includes its own CPU layout and tessellation, inline review content and expand controls. It measures a different range of work. Do not rank the two UIs using these timings.

## Local result

Apple M3 Pro (`Mac15,6`), 18 GiB, arm64, macOS 27.2.1 (26B131), Rust 1.100.0, Xcode 27.2 (27B52). The native GPUI viewport measured 1,280 × 760 pt at 2× scale. The fixture has 2,000 files, five hunks of 20 lines per file, 212,000 Unified rows and 162,000 Split rows. There are no inline review blocks or expand footers.

`--verify-window` drew actual GPUI scenes and dispatched simulated keystrokes through the window. It passed checks for both modes, first/middle/last-file jumps, and the final row in both modes. `--bench-cpu` drove the same benchmark steps with synchronous `Window::draw` calls on the native window. It did not use display-link callbacks or present the scenes. The reported CPU timing covers root render, visible list layout and paint through the marker. It does not measure displayed-frame cadence, smoothness or GPU time.

| Step | Draws | CPU p50/p95, ms |
| --- | ---: | ---: |
| Unified 60 pt | 180 | 0.98 / 1.11 |
| Split 60 pt | 180 | 1.41 / 1.47 |
| Unified 900 pt | 120 | 1.32 / 1.49 |
| Split 900 pt | 120 | 1.79 / 1.89 |
| Unified jumps | 12 | 2.25 / 2.66 |
| Split jumps | 13 | 2.63 / 2.75 |
| Mode switch | 14 | 1.11 / 2.03 |

The fixture took 4.76 ms to generate, then 7.11 ms to parse. Parsing and preparing both layouts took 9.82 ms total. End RSS was 125,056 KiB (122.1 MiB) without a presentation run. The main workspace passed 390 tests with 5 ignored and no GPUI dependency.

The display was asleep and the console was locked. GPUI received no display-link callbacks. The exact-window screenshot command returned `could not create image from window`. There is no PNG or live GPUI cadence result. A separate run of the existing egui release benchmark completed on the locked display. It reported 214,080 rows, 35.15 ms load, and 251.55 MiB end RSS. Its Unified 60 pt CPU p50/p95 was 0.17/0.20 ms (400 samples), Split was 0.19/0.22 ms (300), and Unified 900 pt was 0.29/0.45 ms (150). These are egui's own CPU counters, not verified display cadence or directly comparable GPUI timings.
