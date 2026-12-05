use std::time::{Duration, Instant};

pub(super) struct Snapshot {
    pub path: String,
    deadline: Instant,
    settle_frames: u8,
    pub capture: Option<Capture>,
}

impl Snapshot {
    pub fn new(path: String) -> Self {
        Self { path, deadline: Instant::now() + Duration::from_secs(30), settle_frames: 0, capture: None }
    }

    pub fn ready(&mut self, loaded: bool) -> bool {
        self.settle_frames = self.settle_frames.saturating_add(1).min(30);
        self.settle_frames == 30 && loaded
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

pub(super) struct Capture {
    request: egui::UserData,
    deadline: Instant,
}

impl Capture {
    pub fn start(ctx: &egui::Context) -> Self {
        let request = egui::UserData::new(());
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(request.clone()));
        Self { request, deadline: Instant::now() + Duration::from_secs(5) }
    }

    pub fn save(&self, ctx: &egui::Context, path: &str) -> Result<bool, String> {
        let shot = ctx.input(|i| i.raw.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, user_data, .. } if user_data == &self.request => Some(image.clone()),
            _ => None,
        }));
        if let Some(img) = shot {
            return super::save_png(path, &img).map(|_| true).map_err(|e| format!("Could not write {path}: {e}"));
        }
        if Instant::now() >= self.deadline {
            return Err(format!("Could not capture {path}: the graphics backend did not return a screenshot."));
        }
        ctx.request_repaint();
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_load_can_start_capture_after_the_settle_frames() {
        let mut snapshot = Snapshot::new("test.png".into());
        for _ in 0..60 {
            assert!(!snapshot.ready(false));
        }
        assert!(snapshot.ready(true));
    }

    #[test]
    fn missing_screenshot_reports_an_error() {
        let ctx = egui::Context::default();
        let capture = Capture { request: egui::UserData::new(()), deadline: Instant::now() };
        assert!(capture.save(&ctx, "test.png").unwrap_err().contains("graphics backend"));
    }
}
