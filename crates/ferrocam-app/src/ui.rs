//! The FerroCam window: live preview plus orientation controls.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use ferrocam_core::{CameraInfo, Frame, Orientation, Rotation, Settings, pick_default_camera};

use crate::capture::{CameraStatus, Capture, FrameSink, list_cameras};
use crate::pipeline::{Outputs, process};
use crate::recorder::{Recorder, videos_dir};
use crate::vcam_link::VcamLink;

const RETRY: Duration = Duration::from_secs(2);
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// The newest processed frame, published by the capture thread.
#[derive(Clone)]
pub struct Latest {
    pub preview: Arc<Frame>,
    pub full: Arc<Frame>,
    pub seq: u64,
}

/// A recording in progress.
pub struct Recording {
    pub recorder: Recorder,
    pub started: Instant,
    pub path: PathBuf,
}

/// State shared between the window and the capture thread.
pub struct Shared {
    pub settings: Mutex<Settings>,
    pub latest: Mutex<Option<Latest>>,
    pub ctx: OnceLock<egui::Context>,
    pub recording: Mutex<Option<Recording>>,
    /// Set by the capture thread when it had to stop a recording.
    pub record_note: Mutex<Option<String>>,
}

impl Shared {
    pub fn settings(&self) -> Settings {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Feed the recording, if any; stop it cleanly if the picture size changed.
    fn record(&self, full: &Frame) {
        let Ok(mut rec) = self.recording.lock() else {
            return;
        };
        let Some(r) = rec.as_mut() else { return };
        let ts = r.started.elapsed().as_nanos() as i64 / 100;
        if r.recorder.push(full, ts).is_err() {
            let done = rec.take().expect("checked above");
            let msg = match done.recorder.finish() {
                Ok(()) => format!(
                    "Recording stopped (camera size changed). Saved {}",
                    done.path.display()
                ),
                Err(e) => format!("Recording stopped: {e}"),
            };
            if let Ok(mut n) = self.record_note.lock() {
                *n = Some(msg);
            }
        }
    }

    /// Stop and finish the recording, if any. Returns a message for the user.
    pub fn stop_recording(&self) -> Option<String> {
        let done = self.recording.lock().ok()?.take()?;
        let dropped = done.recorder.dropped;
        Some(match done.recorder.finish() {
            Ok(()) if dropped > 0 => {
                format!("Saved {} ({dropped} frames skipped)", done.path.display())
            }
            Ok(()) => format!("Saved {}", done.path.display()),
            Err(e) => format!("Couldn't finish the recording: {e}"),
        })
    }
}

/// Runs on the capture thread for every webcam frame: transform, feed the
/// virtual camera, publish for the window. Keeps working while minimized.
fn frame_sink(shared: Arc<Shared>) -> FrameSink {
    let mut outputs = Outputs::new();
    let mut link = VcamLink::new();
    let mut seq = 0u64;
    Box::new(move |frame: Frame| {
        process(&frame, &shared.settings(), &mut outputs);
        link.send(&outputs.vcam);
        shared.record(&outputs.full);
        seq += 1;
        let latest = Latest {
            preview: Arc::new(outputs.preview.clone()),
            full: Arc::new(outputs.full.clone()),
            seq,
        };
        if let Ok(mut l) = shared.latest.lock() {
            *l = Some(latest);
        }
        if let Some(ctx) = shared.ctx.get() {
            ctx.request_repaint();
        }
    })
}

pub struct FerroCamApp {
    shared: Arc<Shared>,
    settings_path: PathBuf,
    capture: Option<Capture>,
    cameras: Vec<CameraInfo>,
    selected: Option<usize>,
    open_error: Option<String>,
    next_retry: Instant,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    dirty_since: Option<Instant>,
    note: Option<(String, Instant)>,
    _tray: Option<tray_icon::TrayIcon>,
}

impl FerroCamApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings_path: PathBuf) -> FerroCamApp {
        let settings = Settings::load(&settings_path);
        let shared = Arc::new(Shared {
            settings: Mutex::new(settings),
            latest: Mutex::new(None),
            ctx: OnceLock::new(),
            recording: Mutex::new(None),
            record_note: Mutex::new(None),
        });
        let _ = shared.ctx.set(cc.egui_ctx.clone());
        let hwnd = window_handle(cc);
        let tray = hwnd.and_then(|h| {
            crate::tray::create(
                h,
                cc.egui_ctx.clone(),
                shared.clone(),
                settings_path.clone(),
            )
        });
        FerroCamApp {
            shared,
            settings_path,
            capture: None,
            cameras: Vec::new(),
            selected: None,
            open_error: None,
            next_retry: Instant::now(),
            texture: None,
            shown_seq: 0,
            dirty_since: None,
            note: None,
            _tray: tray,
        }
    }

    /// Open the saved (or first) camera; retried every 2 s while none is open.
    fn ensure_capture(&mut self) {
        if self.capture.is_some() || Instant::now() < self.next_retry {
            return;
        }
        self.next_retry = Instant::now() + RETRY;
        self.cameras = list_cameras().unwrap_or_default();
        let saved = self.shared.settings().camera_id;
        self.selected = pick_default_camera(&self.cameras, saved.as_deref());
        self.open_selected();
    }

    fn open_selected(&mut self) {
        self.capture = None; // stop the old capture thread first
        let Some(cam) = self.selected.and_then(|i| self.cameras.get(i)).cloned() else {
            self.open_error =
                Some("No camera found. Plug one in and FerroCam will pick it up.".into());
            return;
        };
        match Capture::start(&cam.id, frame_sink(self.shared.clone())) {
            Ok(c) => {
                self.capture = Some(c);
                self.open_error = None;
                self.edit_settings(|s| s.camera_id = Some(cam.id.clone()));
            }
            Err(e) => self.open_error = Some(e),
        }
    }

    fn edit_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        if let Ok(mut s) = self.shared.settings.lock() {
            let before = s.clone();
            f(&mut s);
            if *s != before {
                self.dirty_since = Some(Instant::now());
            }
        }
    }

    fn save_if_due(&mut self, force: bool) {
        if let Some(t) = self.dirty_since {
            if force || t.elapsed() >= SAVE_DEBOUNCE {
                let _ = self.shared.settings().save(&self.settings_path);
                self.dirty_since = None;
            }
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.heading("FerroCam");
        ui.add_space(8.0);

        let current = self
            .selected
            .and_then(|i| self.cameras.get(i))
            .map(|c| c.name.clone());
        let mut choice = self.selected;
        egui::ComboBox::from_label("Camera")
            .selected_text(current.unwrap_or_else(|| "None".into()))
            .show_ui(ui, |ui| {
                for (i, cam) in self.cameras.iter().enumerate() {
                    if !ferrocam_core::is_virtual(cam) {
                        ui.selectable_value(&mut choice, Some(i), &cam.name);
                    }
                }
            });
        if choice != self.selected {
            self.selected = choice;
            self.open_selected();
        }
        ui.separator();

        let mut s = self.shared.settings();
        ui.checkbox(&mut s.orientation.flip_h, "Flip horizontal");
        ui.checkbox(&mut s.orientation.flip_v, "Flip vertical");
        ui.checkbox(&mut s.preview_mirror, "Mirror my preview only");
        ui.add_space(6.0);
        ui.label("Rotate");
        ui.horizontal(|ui| {
            for r in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                ui.selectable_value(&mut s.orientation.rotation, r, format!("{}°", r.degrees()));
            }
        });
        ui.add_space(6.0);
        ui.add(egui::Slider::new(&mut s.orientation.zoom, 1.0..=8.0).text("Zoom"));
        let can_pan = s.orientation.zoom > 1.0
            || matches!(s.orientation.rotation, Rotation::R90 | Rotation::R270);
        ui.add_enabled(
            can_pan,
            egui::Slider::new(&mut s.orientation.pan_x, -1.0..=1.0).text("Pan X"),
        );
        ui.add_enabled(
            can_pan,
            egui::Slider::new(&mut s.orientation.pan_y, -1.0..=1.0).text("Pan Y"),
        );
        ui.add_space(6.0);
        if ui.button("Reset").clicked() {
            s.orientation = Orientation::default();
        }
        self.edit_settings(|cur| *cur = s);

        ui.separator();
        if ui.button("📷 Take photo").clicked() {
            self.take_photo();
        }
        let started = self
            .shared
            .recording
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|r| r.started));
        match started {
            Some(t) => {
                let secs = t.elapsed().as_secs();
                if ui
                    .button(format!(
                        "⏹ Stop recording ({:02}:{:02})",
                        secs / 60,
                        secs % 60
                    ))
                    .clicked()
                {
                    self.note = self.shared.stop_recording().map(|m| (m, Instant::now()));
                }
            }
            None => {
                if ui.button("⏺ Record").clicked() {
                    self.start_recording();
                }
            }
        }
        if let Some(msg) = self
            .shared
            .record_note
            .lock()
            .ok()
            .and_then(|mut n| n.take())
        {
            self.note = Some((msg, Instant::now()));
        }
        if let Some((text, at)) = &self.note {
            if at.elapsed() < Duration::from_secs(3) {
                ui.label(text);
            }
        }
    }

    fn latest(&self) -> Option<Latest> {
        self.shared.latest.lock().ok().and_then(|l| l.clone())
    }

    fn start_recording(&mut self) {
        let Some(l) = self.latest() else {
            self.note = Some(("No picture yet".into(), Instant::now()));
            return;
        };
        let dir = videos_dir();
        let path = crate::photo::unique_path(&dir, chrono::Local::now().naive_local(), "mp4");
        let result = std::fs::create_dir_all(&dir)
            .map_err(|e| e.to_string())
            .and_then(|_| {
                Recorder::start(&path, l.full.width, l.full.height, 30).map_err(|e| e.message())
            });
        match result {
            Ok(recorder) => {
                if let Ok(mut r) = self.shared.recording.lock() {
                    *r = Some(Recording {
                        recorder,
                        started: Instant::now(),
                        path,
                    });
                }
            }
            Err(e) => self.note = Some((format!("Couldn't start recording: {e}"), Instant::now())),
        }
    }

    fn take_photo(&mut self) {
        let text = match self.latest() {
            Some(l) => match crate::photo::save_png(
                &l.full,
                &crate::photo::pictures_dir(),
                chrono::Local::now().naive_local(),
            ) {
                Ok(p) => format!("Saved {}", p.display()),
                Err(e) => format!("Couldn't save the photo: {e}"),
            },
            None => "No picture yet".into(),
        };
        self.note = Some((text, Instant::now()));
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        if let Some(l) = self.latest().filter(|l| l.seq != self.shown_seq) {
            self.shown_seq = l.seq;
            let mut rgba = l.preview.data.clone();
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [l.preview.width as usize, l.preview.height as usize],
                &rgba,
            );
            match &mut self.texture {
                Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.texture = Some(ui.ctx().load_texture(
                        "preview",
                        image,
                        egui::TextureOptions::LINEAR,
                    ))
                }
            }
        }

        let message = match (&self.open_error, self.capture.as_ref().map(Capture::status)) {
            (Some(e), _) => Some(e.clone()),
            (None, Some(CameraStatus::Unavailable(e))) => Some(e),
            _ => None,
        };
        ui.centered_and_justified(|ui| {
            if let Some(msg) = message {
                ui.label(msg);
            } else if let Some(t) = &self.texture {
                let [w, h] = t.resolution().map(|v| v as f32);
                let avail = ui.available_size();
                let scale = (avail.x / w).min(avail.y / h).max(0.01);
                ui.add(egui::Image::new(egui::load::SizedTexture::new(
                    t.id(),
                    egui::vec2(w * scale, h * scale),
                )));
            } else {
                ui.label("Starting camera…");
            }
        });
    }
}

/// The native window handle, for the tray to show the window again.
fn window_handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

impl eframe::App for FerroCamApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Closing the window hides it to the tray; Quit is in the tray menu.
        if self._tray.is_some() && ui.ctx().input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        self.ensure_capture();
        egui::Panel::left("controls")
            .resizable(false)
            .show(ui, |ui| self.controls(ui));
        egui::CentralPanel::default().show(ui, |ui| self.preview(ui));
        self.save_if_due(false);
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
}

impl Drop for FerroCamApp {
    fn drop(&mut self) {
        self.save_if_due(true);
        // Finish any recording before the capture thread stops.
        let _ = self.shared.stop_recording();
    }
}
