//! The FerroCam window: live preview plus orientation controls.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use ferrocam_core::{CameraInfo, Frame, Orientation, Rotation, Settings};

use crate::capture::{CameraStatus, Capture, Demand, FrameSink, Target, list_cameras};
use crate::pipeline::{Outputs, Want, process};
use crate::recorder::{Recorder, videos_dir};
use crate::vcam_link::VcamLink;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// The newest processed frame, published by the capture thread.
#[derive(Clone)]
pub struct Latest {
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
    /// Whether the window is showing (not hidden in the tray).
    pub visible: AtomicBool,
    /// The link to the FerroCam virtual camera.
    pub vcam: Mutex<VcamLink>,
}

impl Shared {
    pub fn new(settings: Settings, visible: bool) -> Shared {
        Shared::with_link(settings, visible, VcamLink::new())
    }

    pub fn with_link(settings: Settings, visible: bool, vcam: VcamLink) -> Shared {
        Shared {
            settings: Mutex::new(settings),
            latest: Mutex::new(None),
            ctx: OnceLock::new(),
            recording: Mutex::new(None),
            record_note: Mutex::new(None),
            visible: AtomicBool::new(visible),
            vcam: Mutex::new(vcam),
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Something needs the webcam: the window, a recording, or a viewer.
    pub fn camera_wanted(&self) -> bool {
        self.visible.load(Ordering::Relaxed)
            || self.recording.lock().is_ok_and(|r| r.is_some())
            || self.vcam.lock().is_ok_and(|mut v| v.reader_active())
    }

    /// Feed the recording, if any; stop it cleanly if the picture size changed.
    fn record(&self, full: &Arc<Frame>) {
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
/// virtual camera, publish for the window. Renders only what is in use.
fn frame_sink(shared: Arc<Shared>) -> FrameSink {
    let mut outputs = Outputs::new();
    let mut seq = 0u64;
    Box::new(move |frame: &Frame| {
        let visible = shared.visible.load(Ordering::Relaxed);
        let recording = shared.recording.lock().is_ok_and(|r| r.is_some());
        let mut link = shared.vcam.lock().ok();
        let watched = link.as_mut().is_some_and(|l| l.reader_active());
        let want = Want {
            full: visible || recording,
            vcam: watched,
        };
        if let Some(v) = process(frame, &shared.settings(), want, &mut outputs)
            && let Some(l) = link.as_mut()
        {
            l.send(v);
        }
        drop(link);
        if recording {
            shared.record(outputs.full());
        }
        if visible {
            seq += 1;
            let latest = Latest {
                full: outputs.publish(),
                seq,
            };
            if let Ok(mut l) = shared.latest.lock() {
                *l = Some(latest);
            }
            if let Some(ctx) = shared.ctx.get() {
                ctx.request_repaint();
            }
        }
    })
}

/// Windows is ending the session: close the recording file properly and save
/// the settings before the process is killed.
pub fn on_end_session(shared: &Shared, settings_path: &std::path::Path) {
    let _ = shared.stop_recording();
    let _ = shared.settings().save(settings_path);
}

/// Changed settings are written once they have been still for `SAVE_DEBOUNCE`.
fn save_due(dirty_since: Option<Instant>, now: Instant, force: bool) -> bool {
    dirty_since.is_some_and(|t| force || now.duration_since(t) >= SAVE_DEBOUNCE)
}

/// BGRA to egui's RGBA in one pass.
fn to_color_image(f: &Frame) -> egui::ColorImage {
    let pixels = f
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| egui::Color32::from_rgb(p[2], p[1], p[0]))
        .collect();
    egui::ColorImage::new([f.width as usize, f.height as usize], pixels)
}

/// Texture coordinates for the preview: "mirror my preview only" flips the
/// drawing, not the picture.
fn preview_uv(mirror: bool) -> egui::Rect {
    if mirror {
        egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(0.0, 1.0))
    } else {
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
    }
}

pub struct FerroCamApp {
    shared: Arc<Shared>,
    settings_path: PathBuf,
    capture: Option<Capture>,
    cameras: Vec<CameraInfo>,
    selected: Option<usize>,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    dirty_since: Option<Instant>,
    note: Option<(String, Instant)>,
    _tray: Option<tray_icon::TrayIcon>,
    /// Until when a window started with --tray keeps being re-hidden.
    hide_until: Option<Instant>,
    hwnd: Option<isize>,
    demand: Demand,
}

impl FerroCamApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings_path: PathBuf,
        start_hidden: bool,
    ) -> FerroCamApp {
        let settings = Settings::load(&settings_path);
        let shared = Arc::new(Shared::new(settings, !start_hidden));
        let _ = shared.ctx.set(cc.egui_ctx.clone());
        // Open the camera now, on its own thread: this must not depend on
        // ui(), which does not run while the window is hidden (--tray start).
        let saved = shared.settings().camera_id;
        let demand: Demand = {
            let s = shared.clone();
            Arc::new(move || s.camera_wanted())
        };
        let capture = Some(Capture::start(
            Target::Auto(saved),
            frame_sink(shared.clone()),
            demand.clone(),
        ));
        let hwnd = window_handle(cc);
        if let Some(h) = hwnd {
            crate::window::install(h, shared.clone(), settings_path.clone());
        }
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
            capture,
            cameras: list_cameras().unwrap_or_default(),
            selected: None,
            texture: None,
            shown_seq: 0,
            dirty_since: None,
            note: None,
            // Without a tray icon there would be no way back, so stay visible.
            hide_until: (start_hidden && tray.is_some())
                .then(|| Instant::now() + Duration::from_secs(2)),
            hwnd,
            demand,
            _tray: tray,
        }
    }

    /// Keep the dropdown and saved camera in step with what the capture
    /// thread actually opened.
    fn sync_camera(&mut self) {
        let Some(id) = self.capture.as_ref().and_then(Capture::current_id) else {
            return;
        };
        self.selected = self.cameras.iter().position(|c| c.id == id);
        if self.shared.settings().camera_id.as_deref() != Some(id.as_str()) {
            self.edit_settings(|s| s.camera_id = Some(id));
        }
    }

    fn switch_camera(&mut self, id: String) {
        self.capture = None; // release the old camera first
        // Prefer this camera, but fall back to another if it goes away.
        self.capture = Some(Capture::start(
            Target::Auto(Some(id)),
            frame_sink(self.shared.clone()),
            self.demand.clone(),
        ));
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
        if save_due(self.dirty_since, Instant::now(), force) {
            {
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
        let combo = egui::ComboBox::from_label("Camera")
            .selected_text(current.unwrap_or_else(|| "None".into()))
            .show_ui(ui, |ui| {
                for (i, cam) in self.cameras.iter().enumerate() {
                    if !ferrocam_core::is_virtual(cam) {
                        ui.selectable_value(&mut choice, Some(i), &cam.name);
                    }
                }
            });
        if combo.response.clicked() {
            self.cameras = list_cameras().unwrap_or_default(); // pick up newly plugged cameras
        }
        if choice != self.selected
            && let Some(cam) = choice.and_then(|i| self.cameras.get(i)).cloned()
        {
            self.selected = choice;
            self.switch_camera(cam.id);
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
                    // Flushing the encoder can take a moment; don't freeze the window.
                    let shared = self.shared.clone();
                    std::thread::spawn(move || {
                        if let Some(msg) = shared.stop_recording()
                            && let Ok(mut n) = shared.record_note.lock()
                        {
                            *n = Some(msg);
                        }
                    });
                    self.note = Some(("Saving the recording…".into(), Instant::now()));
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
        if let Some((text, at)) = &self.note
            && at.elapsed() < Duration::from_secs(3)
        {
            ui.label(text);
        }
    }

    /// The newest picture, only while the camera is actually running (not an
    /// old frame left from before a pause or an unplug).
    fn latest(&self) -> Option<Latest> {
        let live = self
            .capture
            .as_ref()
            .is_some_and(|c| c.status() == CameraStatus::Running);
        live.then(|| self.shared.latest.lock().ok().and_then(|l| l.clone()))
            .flatten()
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
            Err(e) => {
                // Don't leave an empty file behind.
                if std::fs::metadata(&path).is_ok_and(|m| m.len() == 0) {
                    let _ = std::fs::remove_file(&path);
                }
                self.note = Some((format!("Couldn't start recording: {e}"), Instant::now()))
            }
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
            let image = to_color_image(&l.full);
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

        let message = match self.capture.as_ref().map(Capture::status) {
            Some(CameraStatus::Unavailable(e)) => Some(e),
            Some(CameraStatus::Paused) => Some("Camera paused (nothing is using it).".to_string()),
            _ => None,
        };
        ui.centered_and_justified(|ui| {
            if let Some(msg) = message {
                ui.label(msg);
            } else if let Some(t) = &self.texture {
                let [w, h] = t.resolution().map(|v| v as f32);
                let avail = ui.available_size();
                let scale = (avail.x / w).min(avail.y / h).max(0.01);
                let mirror = self.shared.settings().preview_mirror;
                ui.add(
                    egui::Image::new(egui::load::SizedTexture::new(
                        t.id(),
                        egui::vec2(w * scale, h * scale),
                    ))
                    .uv(preview_uv(mirror)),
                );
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
        // eframe shows the window after its first frames even when it was
        // created hidden, so a --tray start keeps hiding it for 2 seconds.
        if let (Some(until), Some(hwnd)) = (self.hide_until, self.hwnd) {
            if Instant::now() < until {
                crate::tray::hide_window(hwnd);
                self.shared.visible.store(false, Ordering::Relaxed);
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            } else {
                self.hide_until = None;
            }
        }
        // Closing the window hides it to the tray; Quit is in the tray menu.
        if self._tray.is_some() && ui.ctx().input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.shared.visible.store(false, Ordering::Relaxed);
            // The tray's Quit may come long after this; keep the settings safe.
            self.save_if_due(true);
        } else if self.hide_until.is_none() {
            // ui() runs while the window shows (also after a second launch
            // brought it forward from another process).
            let shown = self.hwnd.is_none_or(crate::tray::is_window_visible);
            self.shared.visible.store(shown, Ordering::Relaxed);
        }
        self.sync_camera();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Shared {
        Shared::with_link(
            Settings::default(),
            true,
            VcamLink::with_name(format!("Local\\FerroCamUiTest-{}-none", std::process::id())),
        )
    }

    fn start_fake_recording(s: &Shared, w: u32, h: u32) -> Arc<Mutex<Vec<i64>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let recorder = Recorder::with_encoder(w, h, move |rx| {
            for (_, ts) in rx {
                seen2.lock().unwrap().push(ts);
            }
            Ok(())
        });
        *s.recording.lock().unwrap() = Some(Recording {
            recorder,
            started: Instant::now(),
            path: PathBuf::from("clip.mp4"),
        });
        seen
    }

    #[test]
    fn record_feeds_the_recorder() {
        let s = shared();
        let seen = start_fake_recording(&s, 4, 4);
        s.record(&Arc::new(Frame::new(4, 4)));
        s.record(&Arc::new(Frame::new(4, 4)));
        assert!(s.stop_recording().unwrap().starts_with("Saved"));
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert!(s.recording.lock().unwrap().is_none());
    }

    #[test]
    fn a_size_change_stops_the_recording_with_a_note() {
        let s = shared();
        start_fake_recording(&s, 4, 4);
        s.record(&Arc::new(Frame::new(8, 8)));
        assert!(s.recording.lock().unwrap().is_none());
        let note = s.record_note.lock().unwrap().clone().unwrap();
        assert!(note.contains("camera size changed"), "{note}");
    }

    #[test]
    fn record_without_a_recording_does_nothing() {
        let s = shared();
        s.record(&Arc::new(Frame::new(4, 4)));
        assert!(s.stop_recording().is_none());
    }

    #[test]
    fn camera_is_wanted_while_visible_or_recording() {
        let s = shared();
        assert!(s.camera_wanted());
        s.visible.store(false, Ordering::Relaxed);
        assert!(!s.camera_wanted(), "hidden, not recording, nobody watching");
        start_fake_recording(&s, 4, 4);
        assert!(s.camera_wanted());
    }

    #[test]
    fn settings_save_after_the_debounce_or_when_forced() {
        let t0 = Instant::now();
        assert!(!save_due(None, t0, true), "nothing changed");
        assert!(!save_due(Some(t0), t0 + Duration::from_millis(100), false));
        assert!(save_due(Some(t0), t0 + SAVE_DEBOUNCE, false));
        assert!(save_due(Some(t0), t0, true));
    }

    #[test]
    fn ending_the_session_finishes_the_recording_and_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        let s = shared();
        s.settings.lock().unwrap().preview_mirror = true;
        let seen = start_fake_recording(&s, 4, 4);
        s.record(&Arc::new(Frame::new(4, 4)));
        on_end_session(&s, &path);
        assert!(s.recording.lock().unwrap().is_none());
        assert_eq!(seen.lock().unwrap().len(), 1, "queued frames were flushed");
        assert!(Settings::load(&path).preview_mirror, "settings were saved");
    }

    #[test]
    fn color_image_swaps_blue_and_red() {
        let mut f = Frame::new(2, 1);
        f.data.copy_from_slice(&[1, 2, 3, 255, 10, 20, 30, 255]);
        let img = to_color_image(&f);
        assert_eq!(img.resolution(), [2, 1]);
        assert_eq!(img.pixels()[0], egui::Color32::from_rgb(3, 2, 1));
        assert_eq!(img.pixels()[1], egui::Color32::from_rgb(30, 20, 10));
    }

    #[test]
    fn mirrored_preview_flips_texture_x_only() {
        let uv = preview_uv(true);
        assert_eq!((uv.min.x, uv.max.x), (1.0, 0.0));
        assert_eq!((uv.min.y, uv.max.y), (0.0, 1.0));
        assert_eq!(
            preview_uv(false),
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
        );
    }
}
