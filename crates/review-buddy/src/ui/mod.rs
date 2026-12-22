//! egui views: window layout, toolbar, keyboard, sheets.

mod ai_profiles;
pub mod avatars;
pub mod blocks;
mod code_font;
pub mod common;
pub mod diff_canvas;
pub mod discuss_panel;
pub mod file_tree_view;
pub mod header;
pub mod icons;
#[cfg(test)]
mod layout_tests;
pub mod markdown;
pub mod overview;
pub mod script;
pub mod settings;
pub mod sidebar;
mod snapshot;

use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use egui::{Key, RichText};
use review_buddy_core::diff::layout::DiffViewMode;
use review_buddy_core::persistence::{AppSettings, LocalStore};
use review_buddy_core::review::keybindings::{KeyBindings, KeyStroke, ReviewAction};
use review_buddy_core::support::synthetic::Shape;
use review_buddy_core::*;

use crate::app::AppState;
use crate::demo::DemoGitHub;
use crate::pr_store::{LoadState, TaskState};
use crate::rt::{Job, Spawner, Wake};
use crate::services::Services;
use crate::theme::{DiffMetrics, Palette};
use common::{gh_button, pal, BtnKind};

/// View state that isn't part of any store.
#[derive(Default)]
pub struct ViewState {
    pub canvases: HashMap<PRRef, diff_canvas::CanvasState>,
    pub trees: HashMap<PRRef, file_tree_view::FileTreeState>,
    pub open_url_text: String,
    pub open_url_error: Option<String>,
    pub palette_query: String,
    pub palette_selected: usize,
    pub settings: settings::SettingsState,
    pub discuss: HashMap<PRRef, discuss_panel::DiscussPanelState>,
    pub overview: HashMap<PRRef, overview::OverviewState>,
    merge_method: Option<MergeMethod>,
    close_save_error: Option<String>,
    quit_without_saving: bool,
}

impl ViewState {
    fn retain_prs(&mut self, prs: &HashMap<PRRef, crate::pr_store::PRStore>) {
        self.canvases.retain(|pr, _| prs.contains_key(pr));
        self.trees.retain(|pr, _| prs.contains_key(pr));
        self.discuss.retain(|pr, _| prs.contains_key(pr));
        self.overview.retain(|pr, _| prs.contains_key(pr));
    }
}

pub struct ReviewBuddyApp {
    pub state: AppState,
    pub view: ViewState,
    jobs: Receiver<Job>,
    metrics: Option<DiffMetrics>,
    code_fonts: code_font::FontSelection,
    snapshot: Option<snapshot::Snapshot>,
    automation_error: Arc<Mutex<Option<String>>>,
    script: Option<script::ScriptRunner>,
    was_focused: bool,
}

impl ReviewBuddyApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Vec<String>, automation_error: Arc<Mutex<Option<String>>>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let fonts = ui_fonts(&ctx);
        install_style(&ctx);
        let (spawner, jobs) = Spawner::new(Some(Wake::from_egui(&ctx)));
        let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
        let synthetic = args.iter().any(|a| a == "--synthetic");
        let services = if synthetic {
            let shape = match arg("--synthetic").as_deref() {
                Some("huge") => Shape::HUGE,
                Some("small") => Shape::SMALL,
                _ => Shape::LARGE,
            };
            let root = std::env::temp_dir().join(format!("rb-synthetic-{}", new_id()));
            Services::new(Arc::new(DemoGitHub::synthetic(shape, 25)), Arc::new(LocalStore::new(root)), AppSettings::default(), None, None)
        } else {
            Services::live()
        };
        let mut state = AppState::new(Arc::new(services), spawner);
        if synthetic {
            state.refresh_inbox();
            state.open(PRRef::new("demo", "synthetic", 1));
        } else {
            // Load the inbox alongside any PR opened at launch, not after it.
            state.refresh_inbox();
            if let Some(r) = arg("--open").and_then(|u| PRRef::parse(&u)) {
                state.open(r);
            }
            crate::storage::start_on_launch(&mut state);
        }
        // `--snapshot <path>`: save a PNG of the window after it settles, then quit (for checks).
        let snapshot = arg("--snapshot").map(snapshot::Snapshot::new);
        let script = if let Some(out) = arg("--perf-run") {
            Some(script::ScriptRunner::perf(out.into(), arg("--perf-only").as_deref()))
        } else {
            arg("--ui-script").map(|s| script::ScriptRunner::script(&s, arg("--snap-dir").map(Into::into).unwrap_or_else(std::env::temp_dir)))
        };
        if script.is_some() {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(1600.0, 1000.0)));
        }
        let code_fonts = code_font::FontSelection::new(&ctx, fonts, &state.services.settings());
        ReviewBuddyApp { state, view: ViewState::default(), jobs, metrics: None, code_fonts, snapshot, script, was_focused: true, automation_error }
    }

    fn drain_jobs(&mut self) {
        while let Ok(j) = self.jobs.try_recv() {
            j(&mut self.state);
        }
    }
}

/// Keeps scroll bars clear of a resizable panel edge: the edge's grab zone reaches a few
/// points into the neighbors, and a press there must resize, not jump a scroll bar.
const EDGE_GAP: f32 = 6.0;

/// A left panel's frame, with `EDGE_GAP` before its resizable right edge.
fn edge_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new().fill(p.panel).inner_margin(egui::Margin { right: EDGE_GAP as i8, ..Default::default() })
}

/// Zed-like visuals and spacing, for both the light and the dark style.
fn install_style(ctx: &egui::Context) {
    // Several things re-lay a frame out before it's shown (a new inline block, a table
    // learning its columns, a panel whose content grew). They can chain within one frame,
    // so allow a few passes; idle frames still take one (the layout sweep checks).
    ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(4).unwrap());
    ctx.all_styles_mut(|s| {
        s.visuals = Palette::new(s.visuals.dark_mode).visuals();
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(8.0, 3.0);
        s.spacing.menu_margin = egui::Margin::same(4);
        s.spacing.window_margin = egui::Margin::same(12);
        s.spacing.interact_size.y = 22.0;
        // Thin scroll bars like Zed's, shown on hover. They get their own strip instead of
        // overlaying content: a press on an overlaid track (the last row of a table, the
        // right edge of a list) would jump the scroll position.
        s.spacing.scroll = egui::style::ScrollStyle::floating();
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating_allocated_width = 10.0;
        s.interaction.resize_grab_radius_side = 4.0;
    });
}

fn ui_fonts(ctx: &egui::Context) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    // The system UI font and SF Mono, so text matches other macOS apps. Fallbacks come next
    // (Apple's symbol and Unicode fonts) and egui's bundled fonts last, so a missing glyph
    // never switches the whole run to a font that looks different.
    let load = |path: &str| std::fs::read(path).ok().map(|b| Arc::new(egui::FontData::from_owned(b)));
    let mut prop: Vec<String> = Vec::new();
    let mut mono: Vec<String> = Vec::new();
    if let Some(d) = load("/System/Library/Fonts/SFNS.ttf").or_else(|| load("/System/Library/Fonts/Helvetica.ttc")) {
        fonts.font_data.insert("ui".into(), d);
        prop.push("ui".into());
    }
    if let Some(d) = load("/System/Library/Fonts/SFNSMono.ttf").or_else(|| load("/System/Library/Fonts/Menlo.ttc")) {
        fonts.font_data.insert("mono".into(), d);
        mono.push("mono".into());
    }
    for (name, path) in [("symbols", "/System/Library/Fonts/Apple Symbols.ttf"), ("unicode", "/Library/Fonts/Arial Unicode.ttf")] {
        if let Some(d) = load(path) {
            fonts.font_data.insert(name.into(), d);
            prop.push(name.into());
            mono.push(name.into());
        }
    }
    for (fam, mut first) in [(egui::FontFamily::Proportional, prop), (egui::FontFamily::Monospace, mono)] {
        let list = fonts.families.entry(fam).or_default();
        first.append(list);
        *list = first;
    }
    ctx.all_styles_mut(|s| {
        use egui::{FontFamily::*, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Small, FontId::new(11.0, Proportional)),
            (TextStyle::Body, FontId::new(13.0, Proportional)),
            (TextStyle::Button, FontId::new(13.0, Proportional)),
            (TextStyle::Heading, FontId::new(18.0, Proportional)),
            (TextStyle::Monospace, FontId::new(12.0, Monospace)),
        ]
        .into();
    });
    fonts
}

impl eframe::App for ReviewBuddyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}

impl ReviewBuddyApp {
    /// An app on the synthetic demo PR, without eframe, for layout tests.
    #[cfg(test)]
    pub fn headless(ctx: &egui::Context, shape: Shape) -> Self {
        Self::headless_with_demo(ctx, Arc::new(DemoGitHub::synthetic(shape, 25)))
    }

    #[cfg(test)]
    fn headless_with_demo(ctx: &egui::Context, demo: Arc<DemoGitHub>) -> Self {
        let fonts = ui_fonts(ctx);
        install_style(ctx);
        let (spawner, jobs) = Spawner::inline();
        let root = std::env::temp_dir().join(format!("rb-headless-{}", new_id()));
        let services = Services::new(demo, Arc::new(LocalStore::new(root)), AppSettings::default(), None, None);
        let mut state = AppState::new(Arc::new(services), spawner);
        state.refresh_inbox();
        state.open(PRRef::new("demo", "synthetic", 1));
        let code_fonts = code_font::FontSelection::new(ctx, fonts, &state.services.settings());
        ReviewBuddyApp {
            state, view: ViewState::default(), jobs, metrics: None, code_fonts, snapshot: None, script: None, was_focused: true,
            automation_error: Arc::new(Mutex::new(None)),
        }
    }

    /// One frame of the whole window.
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let frame_start = std::time::Instant::now();
        self.drain_jobs();
        self.drive_script(&ui.ctx().clone());
        self.state.tick();
        self.view.retain_prs(&self.state.prs);
        let ctx = ui.ctx().clone();
        let settings = self.state.services.settings();
        let font = self.code_fonts.font(&ctx, &settings);
        let spacing = settings.code_spacing() as f32;
        if self.metrics.as_ref().is_none_or(|m| !m.matches(&ctx, &font, spacing)) {
            let metrics = DiffMetrics::new(&ctx, font, spacing);
            code_font::CodeFont { id: metrics.font().clone(), line_height: metrics.line_height }.set_current(&ctx);
            self.metrics = Some(metrics);
        }
        let metrics = self.metrics.as_ref().unwrap().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.view.quit_without_saving {
            for s in self.state.prs.values() {
                s.persist();
            }
            self.state.services.store.flush();
            if let Some(error) = self.state.services.store.write_error() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.view.close_save_error = Some(error);
            }
        }
        // App became active: refresh what may have changed elsewhere.
        let focused = ctx.input(|i| i.focused);
        if focused && !self.was_focused {
            self.state.refresh_inbox_if_stale();
            if let Some(s) = self.state.current_pr_mut() {
                s.check_for_updates(false);
            }
        }
        self.was_focused = focused;
        // Keep timers (inbox refresh, update checks) ticking while idle.
        ctx.request_repaint_after(std::time::Duration::from_secs(5));

        self.keyboard(&ctx);
        let p = Palette::current(&ctx);
        egui::Panel::top("toolbar").exact_size(38.0).frame(egui::Frame::new().fill(p.chrome).inner_margin(egui::Margin::symmetric(8, 0))).show(ui, |ui| {
            self.toolbar(ui);
        });
        egui::Panel::bottom("status").exact_size(28.0).frame(egui::Frame::new().fill(p.chrome).inner_margin(egui::Margin::symmetric(6, 0))).show(ui, |ui| {
            self.status_bar(ui);
        });
        // Side panels never squeeze the diff below CENTRAL_MIN (overlapping panels put one
        // panel's scroll bar under another's resize handle). Each panel's maximum width
        // leaves room for the panels still to come; if even their minimums don't fit, the
        // inbox steps aside until the window is wider.
        const CENTRAL_MIN: f32 = 360.0;
        const INBOX: (f32, f32) = (220.0, 420.0);
        const FILES: (f32, f32) = (180.0, 420.0);
        const DISCUSS: (f32, f32) = (300.0, 640.0);
        let current = self.state.current.clone();
        let show_files = current.as_ref().is_some_and(|r| self.state.prs.get(r).is_some_and(|s| s.diff.is_some()));
        let show_discuss = self.state.ui.show_discuss_panel;
        let later = |files: bool, discuss: bool| (if files { FILES.0 } else { 0.0 }) + (if discuss { DISCUSS.0 } else { 0.0 }) + CENTRAL_MIN;
        let max_for = |ui: &egui::Ui, (min, max): (f32, f32), after: f32| (ui.available_width() - after).clamp(min, max);
        let show_inbox = self.state.ui.show_sidebar && ui.available_width() >= INBOX.0 + later(show_files, show_discuss);
        if show_inbox {
            let max = max_for(ui, INBOX, later(show_files, show_discuss));
            egui::Panel::left("inbox").frame(edge_frame(&p)).resizable(true).default_size(280.0f32.min(max)).size_range(INBOX.0..=max).show(ui, |ui| {
                sidebar::sidebar(ui, &mut self.state);
            });
        }
        if let Some(r) = &current {
            if show_files {
                let max = max_for(ui, FILES, later(false, show_discuss));
                egui::Panel::left("files").frame(edge_frame(&p)).resizable(true).default_size(250.0f32.min(max)).size_range(FILES.0..=max).show(ui, |ui| {
                    let tree = self.view.trees.entry(r.clone()).or_default();
                    if let Some(s) = self.state.prs.get_mut(r) {
                        file_tree_view::file_tree(ui, s, tree);
                    }
                });
            }
        }
        if show_discuss {
            let max = max_for(ui, DISCUSS, CENTRAL_MIN);
            egui::Panel::right("discuss").resizable(true).default_size(380.0f32.min(max)).size_range(DISCUSS.0..=max).show(ui, |ui| {
                match current.as_ref().and_then(|r| self.state.prs.get_mut(r)) {
                    Some(s) => discuss_panel::discuss_panel(ui, s, self.view.discuss.entry(s.pr_ref.clone()).or_default()),
                    None => {
                        ui.label("No pull request open.");
                    }
                }
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.canvas).inner_margin(egui::Margin { right: EDGE_GAP as i8, ..Default::default() })).show(ui, |ui| {
            self.detail(ui, &metrics);
        });
        self.sheets(&ctx);
        self.take_snapshot(&ctx);
        if let Some(r) = &mut self.script {
            r.record_frame(frame_start.elapsed().as_secs_f64() * 1000.0);
        }
    }

    fn shutdown(&mut self) {
        self.state.services.store.flush();
        if let Err(error) = self.state.services.flush_settings() {
            eprintln!("Could not save Review Buddy settings: {error}");
        }
        for s in self.state.prs.values() {
            for c in s.controllers.values() {
                c.shutdown();
            }
        }
    }
}

impl ReviewBuddyApp {
    fn take_snapshot(&mut self, ctx: &egui::Context) {
        let Some(mut snapshot) = self.snapshot.take() else { return };
        if let Some(capture) = &snapshot.capture {
            match capture.save(ctx, &snapshot.path) {
                Ok(true) => {
                    println!("snapshot {}", snapshot.path);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Err(e) => {
                    self.fail_automation(ctx, e);
                    return;
                }
                Ok(false) => {}
            }
        } else {
            let state = self.state.current_pr().map(|s| &s.load_state);
            if let Some(LoadState::Failed(e)) = state {
                self.fail_automation(ctx, format!("Could not load the PR for a screenshot: {e}"));
                return;
            }
            if snapshot.ready(state.is_none_or(|s| *s == LoadState::Loaded)) {
                snapshot.capture = Some(snapshot::Capture::start(ctx));
            } else if snapshot.expired() {
                self.fail_automation(ctx, "Timed out waiting for the PR to load for a screenshot.".into());
                return;
            }
        }
        self.snapshot = Some(snapshot);
        ctx.request_repaint();
    }

    fn fail_automation(&self, ctx: &egui::Context, error: String) {
        *self.automation_error.lock().unwrap() = Some(error);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Zed-style title bar: what's open on the left, the review actions on the right.
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let title = self.state.current_pr().and_then(|s| s.detail.as_ref().map(|d| d.title.clone())).unwrap_or_else(|| "Review Buddy".into());
            let reference = self.state.current.as_ref().map(|r| r.to_string());
            // Title and reference truncate; the controls on the right always fit.
            let right_w = 330.0;
            let w = (ui.available_width() - right_w).max(80.0);
            ui.allocate_ui_with_layout(egui::vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_max_width(w);
                if let Some(r) = reference {
                    ui.add(egui::Label::new(RichText::new(r).size(13.0).color(p.muted_text)).selectable(false));
                }
                ui.add(egui::Label::new(RichText::new(title).size(13.0).color(p.text)).truncate().selectable(false));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::tool_button(ui, "⚙").on_hover_text("Settings (⌘,)").clicked() {
                    self.state.ui.show_settings = true;
                }
                let has_diff = self.state.current_pr().is_some_and(|s| s.diff.is_some()
                    || !s.composers.is_empty() || !s.review_body.is_empty());
                if !has_diff {
                    return;
                }
                let s = self.state.current_pr().unwrap();
                let (pending, n, mode) = (s.pending_comment_count(), s.local_commits.len(), s.view_mode());
                let label = if pending > 0 { format!("Review ({pending}) ▾") } else { "Review ▾".into() };
                if common::gh_button_ex(ui, &label, &["Review (99) ▾"], BtnKind::Primary, true).on_hover_text("Finish your review").clicked() {
                    self.state.ui.show_submit_review = !self.state.ui.show_submit_review;
                }
                if n > 0 && icons::tool_button(ui, &format!("⬆ {n} local")).on_hover_text("Push fix commits to the PR branch").clicked() {
                    self.state.ui.show_push_sheet = true;
                }
                let mut new_mode = mode;
                if icons::segmented(ui, &mut new_mode, &[(DiffViewMode::Unified, "Unified"), (DiffViewMode::Split, "Split")], 12.0) {
                    self.state.current_pr_mut().unwrap().set_mode(new_mode);
                }
            });
        });
    }

    /// Zed-style status bar: panel toggles at the ends, review progress in between.
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let p = pal(ui);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let on = |b: bool| if b { p.text } else { p.muted_text };
            if icons::icon_button(ui, icons::Icon::SidebarLeft, 14.0, on(self.state.ui.show_sidebar), true).on_hover_text("Toggle inbox (⌃⌘S)").clicked() {
                self.state.ui.show_sidebar = !self.state.ui.show_sidebar;
            }
            if let Some(error) = &self.state.cache_error {
                ui.label(egui::RichText::new("Draft not saved").color(p.attention)).on_hover_text(error);
            }
            if let Some(s) = self.state.current_pr() {
                if s.diff.is_some() {
                    ui.add_space(6.0);
                    let (viewed, total) = (s.viewed_count(), s.files().len());
                    ui.add(egui::Label::new(RichText::new(format!("{viewed} / {total} files viewed")).size(12.0).color(p.muted_text)).selectable(false));
                    let threads = s.threads.values().filter(|t| !t.is_resolved).count();
                    if threads > 0 {
                        ui.add_space(8.0);
                        icons::label(ui, &format!("💬 {threads} open"), 12.0, p.muted_text);
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let open = self.state.ui.show_discuss_panel;
                if icons::icon_button(ui, icons::Icon::Sidebar, 14.0, on(open), true).on_hover_text("Toggle Discuss panel (⌘\\)").clicked() {
                    self.state.ui.show_discuss_panel = !open;
                }
                if icons::icon_button(ui, icons::Icon::Sparkle, 13.0, if open { p.ai_accent } else { p.muted_text }, true).on_hover_text("Open or close Discuss").clicked() {
                    self.state.ui.show_discuss_panel = !open;
                }
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new("⌘K  Commands").size(12.0).color(p.placeholder)).selectable(false));
            });
        });
    }

    fn detail(&mut self, ui: &mut egui::Ui, metrics: &DiffMetrics) {
        let p = pal(ui);
        let Some(r) = self.state.current.clone() else {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.label(RichText::new("No pull request selected").size(19.0).strong());
                    ui.label(RichText::new("Pick a PR from the inbox, or press ⌘L to open one by URL.").color(p.muted_text));
                    if ui.button("Open by URL…").clicked() {
                        self.state.ui.show_open_url = true;
                    }
                });
            });
            return;
        };
        let Some(s) = self.state.prs.get_mut(&r) else { return };
        let (saving, save_error) = s.services.store.write_status(&r);
        if saving {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
        }
        if let Some(error) = save_error {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(p.del_marker, format!("Local review data is not saved. Retrying… {error}"));
                if ui.button("Retry now").clicked() {
                    s.services.store.retry(&r);
                }
            });
        }
        match s.load_state.clone() {
            LoadState::Failed(e) if s.diff.is_none() => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.label(RichText::new(format!("⚠ Couldn't load {r}")).size(17.0).strong());
                    ui.label(RichText::new(e).color(p.muted_text));
                    if ui.button("Retry").clicked() {
                        s.load();
                    }
                });
                return;
            }
            LoadState::Loading(msg) | LoadState::Failed(msg) if s.diff.is_none() => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.spinner();
                    ui.label(RichText::new(msg).color(p.muted_text));
                });
                return;
            }
            LoadState::Failed(e) => {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(p.del_marker, format!("Refresh failed. Showing the previous diff. {e}"));
                    if ui.button("Retry").clicked() {
                        s.refresh();
                    }
                });
            }
            _ => {}
        }
        egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 0 }).show(ui, |ui| {
            if s.show_overview {
                let overview = self.view.overview.entry(r.clone()).or_default();
                overview.method = self.view.merge_method;
                overview::overview(ui, s, overview);
                self.view.merge_method = overview.method;
                return;
            }
            let open_discuss = header::pr_header(ui, s);
            ui.separator();
            let cs = self.view.canvases.entry(r.clone()).or_default();
            let action = diff_canvas::diff_canvas(ui, s, cs, metrics);
            if open_discuss || matches!(action, diff_canvas::CanvasAction::OpenDiscussPanel) {
                self.state.ui.show_discuss_panel = true;
            }
        });
        // A new discussion opens the panel.
        if let Some((pr, active)) = self.state.current_pr().and_then(|s| {
            s.active_discuss_id.as_ref().map(|t| (s.pr_ref.clone(), t.clone()))
        }) {
            let discuss = self.view.discuss.entry(pr).or_default();
            if discuss.last_active.as_ref() != Some(&active) {
                discuss.last_active = Some(active);
                self.state.ui.show_discuss_panel = true;
            }
        }
    }

    // MARK: Keyboard

    fn keyboard(&mut self, ctx: &egui::Context) {
        let text_focused = ctx.memory(|m| m.focused().is_some()) && ctx.egui_wants_keyboard_input();
        let modal = self.view.close_save_error.is_some() || self.state.ui.show_open_url || self.state.ui.show_palette
            || self.state.ui.show_push_sheet || self.state.ui.show_submit_review || self.state.ui.show_settings;
        let strokes: Vec<KeyStroke> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => {
                        let name = key_name(*key)?;
                        Some(KeyStroke::with_modifiers(&name, modifiers.mac_cmd || modifiers.command, modifiers.shift, modifiers.alt, modifiers.ctrl))
                    }
                    _ => None,
                })
                .collect()
        });
        for k in strokes {
            let Some(a) = KeyBindings::action(&k, text_focused) else { continue };
            if modal && a != ReviewAction::Cancel {
                continue;
            }
            self.perform(a);
        }
    }

    pub fn perform(&mut self, a: ReviewAction) {
        let st = &mut self.state;
        match a {
            ReviewAction::OpenByUrl => {
                st.ui.show_open_url = true;
                self.view.open_url_text.clear();
                self.view.open_url_error = None;
            }
            ReviewAction::CommandPalette => {
                st.ui.show_palette = true;
                self.view.palette_query.clear();
                self.view.palette_selected = 0;
            }
            ReviewAction::ToggleDiscussPanel => st.ui.show_discuss_panel = !st.ui.show_discuss_panel,
            ReviewAction::ToggleSidebar => st.ui.show_sidebar = !st.ui.show_sidebar,
            ReviewAction::Submit => st.ui.show_submit_review = true,
            ReviewAction::Refresh => st.reload_current(),
            ReviewAction::PushFixes => st.ui.show_push_sheet = true,
            ReviewAction::Cancel => {
                if st.ui.show_palette || st.ui.show_open_url || st.ui.show_push_sheet || st.ui.show_submit_review || st.ui.show_settings {
                    st.ui.show_palette = false;
                    st.ui.show_open_url = false;
                    st.ui.show_push_sheet = false;
                    st.ui.show_submit_review = false;
                    st.ui.show_settings = false;
                } else if let Some(s) = st.current_pr_mut() {
                    s.clear_selection();
                }
            }
            _ => {
                let Some(s) = st.current_pr_mut() else { return };
                match a {
                    ReviewAction::Summarize => s.start_summarize(),
                    ReviewAction::PreReview => s.start_pre_review(),
                    ReviewAction::ToggleSplit => s.toggle_mode(),
                    ReviewAction::ToggleViewed => {
                        if let Some(file) = s.current_diff_file() {
                            s.toggle_viewed(file);
                        }
                    }
                    ReviewAction::CollapseFile => {
                        if let Some(file) = s.current_diff_file() {
                            s.toggle_collapsed(file);
                        }
                    }
                    ReviewAction::Comment => s.start_comment(None, "", None),
                    ReviewAction::Discuss => {
                        if s.start_discuss(None, None).is_some() {
                            st.ui.show_discuss_panel = true;
                        }
                    }
                    ReviewAction::Reply => s.reply_to_focused_thread(),
                    _ => s.navigate(a),
                }
            }
        }
    }

    // MARK: Sheets

    fn sheets(&mut self, ctx: &egui::Context) {
        if let Some(error) = self.view.close_save_error.clone() {
            let m = egui::Modal::new(egui::Id::new("unsaved_review_data")).show(ctx, |ui| {
                ui.heading("Review data is not saved");
                ui.label(error);
                ui.horizontal(|ui| {
                    if ui.button("Keep app open").clicked() {
                        self.view.close_save_error = None;
                    }
                    if ui.button("Retry and quit").clicked() {
                        self.view.close_save_error = None;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button("Quit without saving").clicked() {
                        self.view.quit_without_saving = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
            if m.should_close() {
                self.view.close_save_error = None;
            }
            return;
        }
        if self.state.ui.show_open_url {
            self.open_url_sheet(ctx);
        }
        if self.state.ui.show_palette {
            self.palette(ctx);
        }
        if self.state.ui.show_push_sheet {
            self.push_sheet(ctx);
        }
        if self.state.ui.show_submit_review {
            self.submit_review(ctx);
        }
        if self.state.ui.show_settings {
            settings::settings_window(ctx, &mut self.state, &mut self.view.settings);
        }
    }

    fn open_url_sheet(&mut self, ctx: &egui::Context) {
        if self.view.open_url_text.is_empty() {
            // Prefill from the clipboard isn't available in egui; the field starts empty.
        }
        let mut open = false;
        let mut close = false;
        let m = egui::Modal::new(egui::Id::new("open_url")).show(ctx, |ui| {
            let p = pal(ui);
            ui.set_width(480.0);
            ui.label(RichText::new("Open pull request").size(16.0).strong());
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.view.open_url_text)
                    .hint_text("https://github.com/owner/repo/pull/123  or  owner/repo#123")
                    .desired_width(f32::INFINITY),
            );
            r.request_focus();
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                open = true;
            }
            if let Some(e) = &self.view.open_url_error {
                ui.label(RichText::new(e).size(13.0).color(p.del_marker));
            }
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if gh_button(ui, "Open", BtnKind::Primary, !self.view.open_url_text.is_empty()).clicked() {
                        open = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        });
        if m.should_close() || close {
            self.state.ui.show_open_url = false;
        }
        if open {
            match PRRef::parse(&self.view.open_url_text) {
                Some(r) => {
                    self.state.ui.show_open_url = false;
                    self.state.open(r);
                }
                None => self.view.open_url_error = Some("That doesn't look like a pull request URL.".into()),
            }
        }
    }

    fn palette(&mut self, ctx: &egui::Context) {
        enum Item {
            Action(ReviewAction),
            File(usize),
            Pr(PRRef),
        }
        let mut items: Vec<(String, Option<String>, Option<&'static str>, Item)> = vec![];
        for a in ReviewAction::ALL {
            if a != ReviewAction::CommandPalette && a != ReviewAction::Cancel {
                items.push((a.title().into(), None, a.shortcut(), Item::Action(a)));
            }
        }
        if let Some(s) = self.state.current_pr() {
            for (i, f) in s.files().iter().enumerate() {
                let name = f.path().rsplit('/').next().unwrap_or(f.path()).to_string();
                items.push((name, Some(f.path().to_string()), None, Item::File(i)));
            }
        }
        for sec in &self.state.inbox.sections {
            for pr in &sec.items {
                items.push((pr.title.clone(), Some(pr.pr_ref.to_string()), None, Item::Pr(pr.pr_ref.clone())));
            }
        }
        let q = self.view.palette_query.clone();
        let mut list: Vec<(i64, usize)> = if q.is_empty() {
            (0..items.len().min(60)).map(|i| (0, i)).collect()
        } else {
            let mut v: Vec<(i64, usize)> = items
                .iter()
                .enumerate()
                .filter_map(|(i, it)| {
                    let s1 = KeyBindings::fuzzy_score(&q, &it.0);
                    let s2 = it.1.as_ref().and_then(|s| KeyBindings::fuzzy_score(&q, s)).map(|s| s - 50);
                    s1.into_iter().chain(s2).max().map(|s| (s, i))
                })
                .collect();
            v.sort_by(|a, b| b.0.cmp(&a.0));
            v.truncate(60);
            v
        };
        list.truncate(60);
        let mut run: Option<usize> = None;
        let mut close = false;
        let m = egui::Modal::new(egui::Id::new("palette")).show(ctx, |ui| {
            let p = pal(ui);
            ui.set_width(560.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.view.palette_query).hint_text("Type a command, file or PR…").desired_width(f32::INFINITY).font(egui::FontId::proportional(16.0)));
            r.request_focus();
            if r.changed() {
                self.view.palette_selected = 0;
            }
            let (down, up, enter) = ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter)));
            if down {
                self.view.palette_selected = (self.view.palette_selected + 1).min(list.len().saturating_sub(1));
            }
            if up {
                self.view.palette_selected = self.view.palette_selected.saturating_sub(1);
            }
            if enter {
                run = Some(self.view.palette_selected);
            }
            ui.separator();
            egui::ScrollArea::vertical().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible).max_height(340.0).show(ui, |ui| {
                for (n, (_, i)) in list.iter().enumerate() {
                    let it = &items[*i];
                    let selected = n == self.view.palette_selected;
                    let resp = egui::Frame::new()
                        .fill(if selected { p.accent.gamma_multiply(0.15) } else { egui::Color32::TRANSPARENT })
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(&it.0);
                                    if let Some(s) = &it.1 {
                                        ui.label(RichText::new(s).size(12.0).color(p.muted_text));
                                    }
                                });
                                if let Some(k) = it.2 {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new(k).monospace().size(12.0).color(p.muted_text));
                                    });
                                }
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if selected && (down || up) {
                        resp.scroll_to_me(None);
                    }
                    if resp.clicked() {
                        run = Some(n);
                    }
                }
            });
        });
        if m.should_close() {
            close = true;
        }
        if let Some(n) = run {
            self.state.ui.show_palette = false;
            if let Some((_, i)) = list.get(n) {
                match &items[*i].3 {
                    Item::Action(a) => self.perform(*a),
                    Item::File(f) => {
                        if let Some(s) = self.state.current_pr_mut() {
                            s.scroll_to_file(*f);
                        }
                    }
                    Item::Pr(r) => self.state.open(r.clone()),
                }
            }
        }
        if close {
            self.state.ui.show_palette = false;
        }
    }

    fn push_sheet(&mut self, ctx: &egui::Context) {
        let Some(s) = self.state.current_pr_mut() else {
            self.state.ui.show_push_sheet = false;
            return;
        };
        if s.push_review.is_none() && s.push_state == TaskState::Idle && !s.push_sent {
            s.prepare_push_review();
        }
        let mut close = false;
        let mut patch = None;
        let m = egui::Modal::new(egui::Id::new("push")).show(ctx, |ui| {
            let p = pal(ui);
            ui.set_width(620.0);
            ui.label(RichText::new("Push fix commits").size(16.0).strong());
            if let Some(plan) = &s.push_review {
                ui.label(format!("Destination  {}/tree/{}", plan.repository, plan.branch));
                ui.label(RichText::new(&plan.sha).monospace().size(13.0));
                egui::ScrollArea::vertical().max_height((ctx.content_rect().height() * 0.53).max(100.0)).show(ui, |ui| {
                    for c in &plan.commits {
                        egui::CollapsingHeader::new(format!("{}  {}  —  {}", c.short_sha(), c.subject, c.author))
                            .id_salt(&c.sha)
                            .show(ui, |ui| match plan.patches.get(&c.sha) {
                                None => { patch = Some(c.sha.clone()); }
                                Some(None) => { ui.spinner(); }
                                Some(Some(Ok(diff))) if diff.is_empty() => { ui.label("No file changes."); }
                                Some(Some(Ok(diff))) => {
                                    egui::ScrollArea::horizontal().id_salt(&c.sha).show(ui, |ui| {
                                        ui.add(code_font::CodeFont::current(ui).label(diff, p.text).extend());
                                    });
                                }
                                Some(Some(Err(e))) => { ui.colored_label(p.del_marker, e); }
                            });
                    }
                });
            }
            if !s.push_sent {
                if let Some(reason) = s.push_disabled_reason() {
                    ui.colored_label(p.del_marker, reason);
                }
            } else {
                ui.label("The confirmed commits were pushed.");
            }
            if let TaskState::Failed(e) = &s.push_state {
                ui.colored_label(p.del_marker, e);
                if s.can_push() && ui.button("Review latest commits").clicked() {
                    s.prepare_push_review();
                }
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Fast-forward only.").size(12.0).color(p.muted_text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let TaskState::Running(message) = &s.push_state {
                        ui.spinner();
                        ui.label(message);
                    } else {
                        if let Some(plan) = &s.push_review {
                            if gh_button(ui, &format!("Push {} commit(s)", plan.commits.len()), BtnKind::Primary, s.can_push()).clicked() {
                                s.push(|_, _| {});
                            }
                        }
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    }
                });
            });
        });
        if let Some(sha) = patch {
            s.request_commit_patch(sha);
        }
        if (m.should_close() || close) && !s.push_state.is_running() {
            s.push_review = None;
            s.push_sent = false;
            s.push_state = TaskState::Idle;
            self.state.ui.show_push_sheet = false;
        }
    }

    fn submit_review(&mut self, ctx: &egui::Context) {
        let Some(s) = self.state.current_pr_mut() else {
            self.state.ui.show_submit_review = false;
            return;
        };
        let mut event = s.review_event.unwrap_or(ReviewEvent::Comment);
        let mut close = false;
        let m = egui::Modal::new(egui::Id::new("submit_review")).show(ctx, |ui| {
            let p = pal(ui);
            ui.set_width(420.0);
            ui.label(RichText::new("Finish your review").size(15.0).strong());
            let mut body = s.review_body.clone();
            let editor = egui::TextEdit::multiline(&mut body).desired_rows(5).desired_width(f32::INFINITY).hint_text("Leave a comment");
            if ui.add_enabled(!s.submit_state.is_running(), editor).changed() {
                s.update_review_body(body);
            }
            let mut detached: Vec<_> = s.composers.values().filter(|c| s.detached_draft(c)).cloned().collect();
            detached.sort_by(|a, b| a.id.cmp(&b.id));
            if !detached.is_empty() {
                ui.label("Older drafts and drafts without a current location. Copy the text into a new draft after reviewing the diff.");
                egui::ScrollArea::vertical().id_salt("detached-drafts").max_height(150.0).show(ui, |ui| {
                    for draft in detached {
                        ui.push_id(&draft.id, |ui| {
                            let label = draft.anchor().map(|a| a.label()).unwrap_or_else(|| match draft.kind {
                                crate::pr_store::ComposerKind::Reply { .. } => "Reply".into(),
                                _ => "Comment edit".into(),
                            });
                            ui.label(label);
                            if let Some(revision) = &draft.revision {
                                ui.label(RichText::new(format!("{:.7}…{:.7}", revision.base_oid, revision.head_oid)).monospace());
                            }
                            ui.label(&draft.text);
                            ui.horizontal(|ui| {
                                if ui.button("Copy draft").clicked() {
                                    ui.ctx().copy_text(draft.text.clone());
                                }
                                if ui.button("Discard draft").clicked() {
                                    s.cancel_composer(&draft.id);
                                }
                            });
                        });
                        ui.separator();
                    }
                });
            }
            let own = s.detail.as_ref().map(|d| d.author == d.viewer_login).unwrap_or(false);
            for (e, detail) in [
                (ReviewEvent::Comment, "Submit general feedback without explicit approval."),
                (ReviewEvent::Approve, "Give your approval to merge these changes."),
                (ReviewEvent::RequestChanges, "Submit feedback that must be addressed before merging."),
            ] {
                let enabled = e == ReviewEvent::Comment || !own;
                ui.add_enabled_ui(enabled, |ui| {
                    if ui.radio_value(&mut event, e, RichText::new(e.title()).strong()).changed() {
                        s.review_event = Some(event);
                        s.persist();
                    }
                    ui.label(RichText::new(detail).size(12.5).color(p.muted_text));
                });
            }
            let problem = s.review_publish_problem();
            if let Some(problem) = problem {
                ui.colored_label(p.del_marker, problem);
                if s.pending_review_id.is_some() {
                    egui::CollapsingHeader::new("Pending comments on GitHub").show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            for (path, comment) in s.threads.values().flat_map(|t| {
                                t.comments.iter().filter(|c| c.is_pending).map(|c| (&t.path, c))
                            }) {
                                ui.label(format!("{path}: {}", comment.body));
                                if ui.small_button("Copy comment").clicked() {
                                    ui.ctx().copy_text(comment.body.clone());
                                }
                            }
                        });
                    });
                }
            }
            if let TaskState::Failed(e) = &s.submit_state {
                ui.label(RichText::new(e).size(13.0).color(p.del_marker));
            }
            ui.horizontal(|ui| {
                let n = s.pending_comment_count();
                ui.label(RichText::new(format!("{n} pending comment{}", if n == 1 { "" } else { "s" })).size(13.0).color(p.muted_text));
                if s.pending_review_id.is_some() && gh_button(ui, "Discard", BtnKind::Danger, !s.review_mutation_running()).clicked() {
                    s.discard_pending_review();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ok = !s.review_mutation_running() && problem.is_none() && (event != ReviewEvent::Comment || !s.review_body.is_empty() || n > 0);
                    let cmd_enter = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Enter));
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if s.submit_state.is_running() {
                        ui.spinner();
                    } else if gh_button(ui, "Submit review", BtnKind::Primary, ok).clicked() || (cmd_enter && ok) {
                        s.submit_review(event, |_, _| {});
                    }
                });
            });
        });
        if m.should_close() || close {
            self.state.ui.show_submit_review = false;
        }
    }
}

fn key_name(k: Key) -> Option<String> {
    Some(match k {
        Key::Escape => "escape".into(),
        Key::Enter => "return".into(),
        Key::Backslash => "\\".into(),
        Key::OpenBracket => "[".into(),
        Key::CloseBracket => "]".into(),
        Key::Comma => ",".into(),
        Key::Slash => "/".into(),
        k => {
            let n = k.name();
            if n.chars().count() == 1 { n.to_lowercase() } else { return None }
        }
    })
}

pub(crate) fn save_png(path: &str, img: &egui::ColorImage) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.size[0] as u32, img.size[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(std::io::Error::other)?;
    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    w.write_image_data(&bytes).map_err(std::io::Error::other)?;
    w.finish().map_err(std::io::Error::other)
}

#[cfg(test)]
mod style_tests {
    #[test]
    fn view_caches_drop_evicted_prs() {
        let ctx = egui::Context::default();
        let app = super::ReviewBuddyApp::headless(&ctx, super::Shape::SMALL);
        let kept = app.state.current.clone().unwrap();
        let evicted = super::PRRef::new("demo", "synthetic", 999);
        let mut view = super::ViewState::default();
        for pr in [&kept, &evicted] {
            view.canvases.entry(pr.clone()).or_default();
            view.trees.entry(pr.clone()).or_default();
            view.discuss.entry(pr.clone()).or_default();
            view.overview.entry(pr.clone()).or_default();
        }
        view.retain_prs(&app.state.prs);
        assert!(view.canvases.contains_key(&kept) && !view.canvases.contains_key(&evicted));
        assert!(view.trees.contains_key(&kept) && !view.trees.contains_key(&evicted));
        assert!(view.discuss.contains_key(&kept) && !view.discuss.contains_key(&evicted));
        assert!(view.overview.contains_key(&kept) && !view.overview.contains_key(&evicted));
    }

    /// A button with its own stroke keeps its size when hovered.
    #[test]
    fn buttons_do_not_shrink_on_hover() {
        let ctx = egui::Context::default();
        super::install_style(&ctx);
        let frame = |pos: Option<egui::Pos2>| {
            let mut input = egui::RawInput::default();
            if let Some(p) = pos {
                input.events.push(egui::Event::PointerMoved(p));
            }
            let mut rect = egui::Rect::NOTHING;
            let _ = ctx.run_ui(input, |ui| {
                let b = egui::Button::new("Confirm squash and merge").fill(egui::Color32::GREEN).stroke(egui::Stroke::NONE);
                rect = ui.add(b).rect;
            });
            rect
        };
        let idle = frame(None);
        let _ = frame(Some(idle.center()));
        let hovered = frame(Some(idle.center()));
        assert_eq!(idle.size(), hovered.size());
    }
}
