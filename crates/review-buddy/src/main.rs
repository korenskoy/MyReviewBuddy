//! Native GitHub pull request reviewer.
#![cfg_attr(all(feature = "gpui-ui", not(feature = "egui-ui")), allow(dead_code))]

#[cfg(not(any(feature = "egui-ui", feature = "gpui-ui")))]
compile_error!("Enable either egui-ui or gpui-ui.");

mod app;
mod demo;
mod discuss;
mod file_tree;
mod pr_store;
mod pr_store_ai;
mod rt;
mod services;
mod storage;
#[cfg(feature = "egui-ui")]
mod theme;
#[cfg(feature = "egui-ui")]
mod ui;

#[cfg(feature = "gpui-ui")]
mod gpui_ui;

#[cfg(test)]
mod tests;

#[cfg(feature = "gpui-ui")]
fn main() -> std::process::ExitCode {
    gpui_ui::run(std::env::args().collect())
}

#[cfg(all(feature = "egui-ui", not(feature = "gpui-ui")))]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let captures = args.iter().any(|a| a == "--snapshot")
        || args.windows(2).any(|p| p[0] == "--ui-script" && p[1].split(';').any(|cmd| cmd == "snap" || cmd.starts_with("snap:")));
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../Resources/AppIcon.png"))
        .expect("bundled application icon must be a valid PNG");
    let options = eframe::NativeOptions {
        // On macOS, Glow reads the captured framebuffer synchronously. Wgpu may not
        // deliver a mapped screenshot; keep that backend for ordinary use and perf.
        renderer: if captures { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu },
        viewport: egui::ViewportBuilder::default()
            .with_title("Review Buddy")
            .with_icon(icon)
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    };
    let automation_error = std::sync::Arc::new(std::sync::Mutex::new(None));
    let report = automation_error.clone();
    let result = eframe::run_native("Review Buddy", options, Box::new(move |cc| {
        Ok(Box::new(ui::ReviewBuddyApp::new(cc, args, report)))
    }));
    if let Err(e) = result {
        eprintln!("{e}");
        return std::process::ExitCode::FAILURE;
    }
    if let Some(error) = automation_error.lock().unwrap().take() {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
