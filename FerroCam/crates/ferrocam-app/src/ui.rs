//! The FerroCam window: live preview plus orientation controls.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use ferrocam_core::{CameraInfo, Frame, Look, Orientation, Settings, Shot, Tone};

use crate::capture::{CameraStatus, Capture, Demand, FrameSink, Target, list_cameras};
use crate::follow::Follower;
use crate::idle::{self, IdleTimer};
use crate::layout::{self, fit, layout, panel_floats};
use crate::pipeline::{Improver, Outputs, Want, process};
use crate::preview::Preview;
use crate::recorder::{Recorder, videos_dir};
use crate::theme;
use crate::vcam_link::VcamLink;
use crate::widgets::{Icon, choice, icon_button, record_button, slider, switch, text_button};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// How long a message stays over the picture.
const NOTE: Duration = Duration::from_secs(4);
/// How often to check whether FerroCam is being used.
const IDLE_CHECK: Duration = Duration::from_secs(1);
/// How far an arrow key moves the picture, as a share of its width.
const KEY_STEP: f32 = 0.02;

/// The newest processed frame, published by the capture thread.
#[derive(Clone)]
pub struct Latest {
    pub full: Arc<Frame>,
    pub seq: u64,
    /// How it was framed (zoom and pan move by themselves while following).
    pub view: Orientation,
    /// Whether a face is being followed.
    pub has_face: bool,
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
    pub record_note: Arc<Mutex<Option<String>>>,
    /// Recordings being finished on background threads.
    finishing: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// Why "Follow my face" can't find faces, if it can't.
    pub face_problem: Arc<Mutex<Option<String>>>,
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
            record_note: Arc::new(Mutex::new(None)),
            finishing: Mutex::new(Vec::new()),
            face_problem: Arc::new(Mutex::new(None)),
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

    /// Somebody is using FerroCam, or a recording is still being written.
    pub fn in_use(&self) -> bool {
        self.camera_wanted() || self.recording_busy()
    }

    /// Feed the recording, if any. If the frame can't be recorded (the picture
    /// size changed, or the encoder stopped), the recording is finished on
    /// another thread so the camera keeps feeding Discord meanwhile.
    fn record(&self, full: &Arc<Frame>) {
        let stopped = {
            let Ok(mut rec) = self.recording.lock() else {
                return;
            };
            let Some(r) = rec.as_mut() else { return };
            let ts = r.started.elapsed().as_nanos() as i64 / 100;
            match r.recorder.push(full, ts) {
                Ok(()) => return,
                Err(e) => {
                    let why = if e.code() == windows::Win32::Foundation::E_INVALIDARG {
                        Ended::SizeChanged
                    } else {
                        Ended::EncoderStopped
                    };
                    (rec.take().expect("checked above"), why)
                }
            }
        };
        self.finish_in_background(stopped.0, stopped.1);
    }

    fn finish_in_background(&self, done: Recording, why: Ended) {
        let note = self.record_note.clone();
        let handle = std::thread::spawn(move || {
            let msg = finish_message(done, why);
            if let Ok(mut n) = note.lock() {
                *n = Some(msg);
            }
        });
        if let Ok(mut f) = self.finishing.lock() {
            f.retain(|h| !h.is_finished());
            f.push(handle);
        }
    }

    /// The Stop button: hand the recording to a thread so the window doesn't
    /// freeze while the encoder flushes. Its message arrives in `record_note`.
    pub fn stop_recording_in_background(&self) {
        if let Some(done) = self.recording.lock().ok().and_then(|mut r| r.take()) {
            self.finish_in_background(done, Ended::User);
        }
    }

    /// Wait for recordings that are still being finished in the background.
    pub fn wait_for_finishing(&self) {
        let pending = self
            .finishing
            .lock()
            .map(|mut f| std::mem::take(&mut *f))
            .unwrap_or_default();
        for h in pending {
            let _ = h.join();
        }
    }

    /// A recording is running or still being written: worth holding shutdown for.
    pub fn recording_busy(&self) -> bool {
        self.recording.lock().is_ok_and(|r| r.is_some())
            || self
                .finishing
                .lock()
                .is_ok_and(|f| f.iter().any(|h| !h.is_finished()))
    }

    /// Stop and finish the recording, if any, and wait for any being finished
    /// in the background. Returns a message for the user.
    pub fn stop_recording(&self) -> Option<String> {
        let done = self.recording.lock().ok().and_then(|mut r| r.take());
        let msg = done.map(|d| finish_message(d, Ended::User));
        self.wait_for_finishing();
        msg
    }
}

/// Why a recording ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    User,
    SizeChanged,
    EncoderStopped,
}

/// Finish the file and describe the result for the user.
fn finish_message(done: Recording, why: Ended) -> String {
    let dropped = done.recorder.dropped;
    let path = done.path.display().to_string();
    match (done.recorder.finish(), why) {
        (Ok(()), Ended::SizeChanged) => {
            format!("Recording stopped (camera size changed). Saved {path}")
        }
        (Ok(()), Ended::EncoderStopped) => format!("Recording stopped. Saved {path}"),
        (Ok(()), Ended::User) if dropped > 0 => format!("Saved {path} ({dropped} frames skipped)"),
        (Ok(()), Ended::User) => format!("Saved {path}"),
        (Err(e), Ended::User) => format!("Couldn't finish the recording: {e}"),
        (Err(e), _) => format!("Recording stopped: {e}"),
    }
}

/// Runs on the capture thread for every webcam frame: transform, feed the
/// virtual camera, publish for the window. Renders only what is in use.
fn frame_sink(shared: Arc<Shared>) -> FrameSink {
    let mut outputs = Outputs::new();
    let mut seq = 0u64;
    let mut improver = Improver::default();
    let mut follower = Follower::new(shared.face_problem.clone());
    let clock = Instant::now();
    Box::new(move |frame: &mut Frame| {
        let visible = shared.visible.load(Ordering::Relaxed);
        let recording = shared.recording.lock().is_ok_and(|r| r.is_some());
        let mut link = shared.vcam.lock().ok();
        let watched = link.as_mut().is_some_and(|l| l.reader_active());
        let want = Want {
            full: visible || recording,
            vcam: watched,
        };
        // Only what shapes the picture; no clone of the whole Settings per frame.
        let (mut look, follow, shot, clean_up, auto_light) = shared
            .settings
            .lock()
            .map(|s| {
                let look = Look {
                    orientation: s.orientation,
                    tone: s.tone,
                    aim: None,
                };
                (look, s.follow_face, s.shot, s.clean_up, s.auto_light)
            })
            .unwrap_or_default();
        if want.full || want.vcam {
            improver.improve(frame, clean_up, auto_light, clock.elapsed());
        }
        if !follow {
            follower.stop();
        } else if want.full || want.vcam {
            look.aim = Some(follower.aim(frame, &look.orientation, shot, clock.elapsed()));
        }
        if let Some(v) = process(frame, &look, want, &mut outputs)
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
            let size = (frame.width, frame.height);
            let latest = Latest {
                full: outputs.publish(),
                seq,
                view: look.orientation_for(size, size),
                has_face: follower.has_face(),
            };
            if let Ok(mut l) = shared.latest.lock() {
                *l = Some(latest);
            }
            if let Some(ctx) = shared.ctx.get() {
                // A plain request_repaint() draws the window twice per request.
                ctx.request_repaint_after(Duration::from_millis(1));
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

/// A move on screen (points) in the picture's own pixels. The preview is drawn
/// at `scale` points per pixel, flipped when mirrored.
fn screen_to_output(delta: egui::Vec2, scale: f32, mirror: bool) -> (f32, f32) {
    let dx = delta.x / scale;
    (if mirror { -dx } else { dx }, delta.y / scale)
}

/// The framing the mouse starts from: while following, what is on screen, so
/// the picture doesn't jump when the user takes over.
fn on_screen(s: &Settings, shown: Orientation) -> Orientation {
    if s.follow_face { shown } else { s.orientation }
}

/// The user framed the picture by hand, which ends following.
fn frame_by_hand(s: &mut Settings, o: Orientation) {
    s.orientation = o;
    s.follow_face = false;
}

/// OBS-style framing on the preview: drag to move the picture, scroll to zoom
/// around the cursor, double-click to reset. Returns the new orientation if
/// the mouse changed it. `size` is the picture's size in pixels (the preview
/// shows the full-size picture, so source and output sizes are the same).
fn frame_with_mouse(
    ui: &egui::Ui,
    response: &egui::Response,
    o: Orientation,
    size: (u32, u32),
    scale: f32,
    mirror: bool,
) -> Option<Orientation> {
    if response.double_clicked() {
        return Some(Orientation {
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            ..o
        });
    }
    let mut next = o;
    if response.dragged() {
        let (dx, dy) = screen_to_output(response.drag_delta(), scale, mirror);
        next = next.dragged(size, size, dx, dy);
    }
    if response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0
            && let Some(pos) = response.hover_pos()
        {
            let (ax, ay) = screen_to_output(pos - response.rect.center(), scale, mirror);
            next = next.zoomed_at(size, size, (scroll / 200.0).exp(), ax, ay);
        }
    }
    // Show a hand when there is room to move the picture.
    if next.dragged(size, size, 1.0, 1.0) != next || next.dragged(size, size, -1.0, -1.0) != next {
        let icon = if response.dragged() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        };
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(icon);
        }
    }
    (next != o).then_some(next)
}

/// The arrow keys move the picture as dragging does, in the direction seen on
/// screen, unless a control has the keyboard.
fn frame_with_keys(
    ctx: &egui::Context,
    o: Orientation,
    size: (u32, u32),
    mirror: bool,
) -> Option<Orientation> {
    if ctx.memory(|m| m.focused().is_some()) {
        return None;
    }
    let presses = |key| ctx.input(|i| i.num_presses(key)) as f32;
    let x = presses(egui::Key::ArrowRight) - presses(egui::Key::ArrowLeft);
    let y = presses(egui::Key::ArrowDown) - presses(egui::Key::ArrowUp);
    let step = size.0 as f32 * KEY_STEP;
    let (dx, dy) = screen_to_output(egui::vec2(x, y) * step, 1.0, mirror);
    let next = o.dragged(size, size, dx, dy);
    ((x, y) != (0.0, 0.0) && next != o).then_some(next)
}

/// Three slots for favourite framings: a click fills an empty slot or goes
/// back to a filled one; right-click replaces or clears it.
fn saved_views(ui: &mut egui::Ui, s: &mut Settings) {
    let now = s.saved_view();
    let mut chosen = None;
    let size = egui::vec2(32.0, 32.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, slot) in s.views.slots().into_iter().enumerate() {
            let n = i + 1;
            let Some(view) = *slot else {
                let label = format!("Save this framing as view {n}");
                if icon_button(ui, Icon::Plus, &label, size, false).clicked() {
                    *slot = Some(now);
                }
                continue;
            };
            let button = text_button(ui, &n.to_string(), size, view == now)
                .on_hover_text("Click to use. Right-click to replace or clear.");
            if button.clicked() {
                chosen = Some(view);
            }
            button.context_menu(|ui| {
                if ui.button("Replace with this framing").clicked() {
                    *slot = Some(now);
                    ui.close();
                }
                if ui.button("Clear").clicked() {
                    *slot = None;
                    ui.close();
                }
            });
        }
    });
    if let Some(v) = chosen {
        s.use_view(v);
    }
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
    preview: Option<Preview>,
    shown_seq: u64,
    /// How the picture on screen was framed.
    shown_view: Orientation,
    has_face: bool,
    /// The panel is open over the picture, in a window too narrow for both.
    floating_panel: bool,
    idle: IdleTimer,
    idle_check: Instant,
    /// Closing for good, not to the tray.
    quitting: bool,
    dirty_since: Option<Instant>,
    note: Option<(String, Instant)>,
    tray: Option<crate::tray::Tray>,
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
        theme::apply(&cc.egui_ctx);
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
            preview: None,
            floating_panel: false,
            idle: IdleTimer::default(),
            idle_check: Instant::now(),
            quitting: false,
            shown_seq: 0,
            shown_view: Orientation::default(),
            has_face: false,
            dirty_since: None,
            note: None,
            // Without a tray icon there would be no way back, so stay visible.
            hide_until: (start_hidden && tray.is_some())
                .then(|| Instant::now() + Duration::from_secs(2)),
            hwnd,
            demand,
            tray,
        }
    }

    /// The window was asked to close, and there is a tray to go to.
    fn closes_to_tray(&self, ctx: &egui::Context) -> bool {
        self.tray.is_some() && !self.quitting && ctx.input(|i| i.viewport().close_requested())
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

    /// Which camera to use.
    fn camera_menu(&mut self, ui: &mut egui::Ui) {
        let current = self
            .selected
            .and_then(|i| self.cameras.get(i))
            .map(|c| c.name.clone());
        let mut choice = self.selected;
        let combo = egui::ComboBox::from_id_salt("camera")
            .selected_text(current.unwrap_or_else(|| "No camera".into()))
            .width(ui.available_width())
            .truncate()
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
    }

    /// The settings panel's contents.
    fn controls(&mut self, ui: &mut egui::Ui) {
        self.camera_menu(ui);
        line(ui);

        let mut s = self.shared.settings();
        switch(ui, &mut s.follow_face, "Follow my face")
            .on_hover_text("Zooms in and keeps your face centred, in Discord and recordings too.");
        if s.follow_face {
            choice(ui, &mut s.shot, &Shot::ALL.map(|shot| (shot, shot.name())));
            let problem = self.shared.face_problem.lock().ok().and_then(|p| p.clone());
            let state = match problem {
                Some(p) => p,
                None if self.has_face => "Following you".into(),
                None => "Looking for your face…".into(),
            };
            ui.colored_label(theme::QUIET, state);
        } else {
            // While following, zoom moves by itself.
            let zoom = &mut s.orientation.zoom;
            ui.scope(|ui| slider(ui, "Zoom", zoom, 1.0..=8.0, |v| format!("{v:.1}×"), |v| v));
        }
        line(ui);

        let o = &mut s.orientation;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let size = egui::vec2((ui.available_width() - 18.0) / 4.0, 34.0);
            let mut button = |icon, label, on| icon_button(ui, icon, label, size, on).clicked();
            if button(Icon::FlipHorizontal, "Flip horizontal", o.flip_h) {
                o.flip_h = !o.flip_h;
            }
            if button(Icon::FlipVertical, "Flip vertical", o.flip_v) {
                o.flip_v = !o.flip_v;
            }
            if button(Icon::RotateLeft, "Rotate left", false) {
                o.rotation = o.rotation.left();
            }
            if button(Icon::RotateRight, "Rotate right", false) {
                o.rotation = o.rotation.right();
            }
        });
        switch(ui, &mut s.preview_mirror, "Mirror my preview only")
            .on_hover_text("Others still see the picture unmirrored.");
        line(ui);

        switch(ui, &mut s.clean_up, "Clean up picture")
            .on_hover_text("Smooths away the webcam's blocky squares and blotches.");
        switch(ui, &mut s.auto_light, "Auto light")
            .on_hover_text("Lifts shadows and restores contrast.");
        for (label, value) in [
            ("Brightness", &mut s.tone.brightness),
            ("Contrast", &mut s.tone.contrast),
        ] {
            let show = |v: f64| format!("{:.0}", v * 100.0);
            ui.scope(|ui| slider(ui, label, value, -1.0..=1.0, show, |v| v / 100.0));
        }
        line(ui);

        quit_when_idle(ui, &mut s.quit_after_minutes);
        let wide = egui::vec2(ui.available_width(), 32.0);
        if text_button(ui, "Reset picture", wide, false)
            .on_hover_text("Back to the plain webcam picture. Saved views stay.")
            .clicked()
        {
            s.orientation = Orientation::default();
            s.follow_face = false;
            s.tone = Tone::default();
            s.clean_up = false;
            s.auto_light = false;
        }
        self.edit_settings(|cur| *cur = s);
    }

    /// Saved views, photo and record, and the button that hides the panel.
    fn bar(&mut self, ui: &mut egui::Ui, bar: egui::Rect, panel: bool) {
        let place = |ui: &mut egui::Ui, center: egui::Pos2, size: egui::Vec2| {
            let rect = egui::Rect::from_center_size(center, size);
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout))
        };
        let c = bar.center();

        let mut s = self.shared.settings();
        let left = egui::pos2(bar.left() + 54.0, c.y);
        saved_views(&mut place(ui, left, egui::vec2(108.0, 32.0)), &mut s);
        self.edit_settings(|cur| *cur = s);

        let photo = egui::vec2(40.0, 40.0);
        let mut at = place(ui, c - egui::vec2(60.0, 0.0), photo);
        if icon_button(&mut at, Icon::Camera, "Take photo", photo, false).clicked() {
            self.take_photo();
        }

        let started = self
            .shared
            .recording
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|r| r.started));
        let mut at = place(ui, c, egui::vec2(50.0, 50.0));
        if record_button(&mut at, started.is_some()).clicked() {
            if started.is_some() {
                // Flushing the encoder can take a moment; don't freeze the window.
                self.shared.stop_recording_in_background();
                self.note = Some(("Saving the recording…".into(), Instant::now()));
            } else {
                self.start_recording();
            }
        }
        if let Some(t) = started {
            let secs = t.elapsed().as_secs();
            ui.painter().text(
                c + egui::vec2(38.0, 0.0),
                egui::Align2::LEFT_CENTER,
                format!("{:02}:{:02}", secs / 60, secs % 60),
                egui::FontId::proportional(14.0),
                theme::TEXT,
            );
        }

        let size = egui::vec2(40.0, 32.0);
        let right = egui::pos2(bar.right() - size.x / 2.0, c.y);
        let label = if panel {
            "Hide settings (P)"
        } else {
            "Show settings (P)"
        };
        let mut at = place(ui, right, size);
        let clicked = icon_button(&mut at, Icon::Panel, label, size, panel).clicked();
        let typing = ui.ctx().memory(|m| m.focused().is_some());
        if clicked || (!typing && ui.input(|i| i.key_pressed(egui::Key::P))) {
            self.toggle_panel(ui.max_rect().width());
        }
    }

    /// Whether the settings panel shows, in a window this wide.
    fn panel_open(&self, width: f32) -> bool {
        if panel_floats(width) {
            self.floating_panel
        } else {
            self.shared.settings().show_panel
        }
    }

    fn toggle_panel(&mut self, width: f32) {
        if panel_floats(width) {
            self.floating_panel = !self.floating_panel;
        } else {
            self.edit_settings(|s| s.show_panel = !s.show_panel);
        }
    }

    /// Messages for a few seconds over the bottom of the picture.
    fn notes(&mut self, ui: &egui::Ui, picture: egui::Rect) {
        let arrived = self
            .shared
            .record_note
            .lock()
            .ok()
            .and_then(|mut n| n.take());
        if let Some(msg) = arrived {
            self.note = Some((msg, Instant::now()));
        }
        if let Some((text, at)) = &self.note
            && at.elapsed() < NOTE
        {
            message(ui, picture, egui::Align2::CENTER_BOTTOM, text);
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

    /// The live picture, as large as fits in `space`. Returns where it is.
    fn preview(
        &mut self,
        ui: &mut egui::Ui,
        space: egui::Rect,
        window: &mut eframe::Frame,
    ) -> egui::Rect {
        if self.preview.is_none() {
            self.preview = Preview::new(window);
        }
        if let Some(l) = self.latest().filter(|l| l.seq != self.shown_seq) {
            self.shown_seq = l.seq;
            self.shown_view = l.view;
            self.has_face = l.has_face;
            if let Some(p) = &mut self.preview {
                p.show(&l.full);
            }
        }

        let status = self.capture.as_ref().map(Capture::status);
        let problem = match (status, &self.preview) {
            (Some(CameraStatus::Unavailable(e)), _) => Some(e),
            (Some(CameraStatus::Paused), _) => Some("Camera paused (nothing is using it).".into()),
            (_, None) => Some("Your graphics driver can't show the preview.".to_string()),
            (_, Some(p)) if p.size() == (0, 0) => Some("Starting camera…".into()),
            _ => None,
        };
        let shape = self.preview.as_ref().map(Preview::size);
        let (w, h) = shape.filter(|s| *s != (0, 0)).unwrap_or((1280, 720));
        let (rect, scale) = fit(space, egui::vec2(w as f32, h as f32));
        if let Some(text) = problem {
            ui.painter().rect_filled(rect, 12.0, theme::PANEL);
            message(ui, rect, egui::Align2::CENTER_CENTER, &text);
            return rect;
        }
        let Some(id) = self.preview.as_ref().map(Preview::id) else {
            return rect;
        };
        let settings = self.shared.settings();
        let mirror = settings.preview_mirror;
        let picture = egui::Image::new(egui::load::SizedTexture::new(id, rect.size()))
            .uv(preview_uv(mirror))
            .corner_radius(12);
        picture.paint_at(ui, rect);
        // Not a stop for the Tab key: the arrow keys move the picture instead.
        let sense = egui::Sense::click_and_drag() - egui::Sense::focusable_noninteractive();
        let response = ui.interact(rect, ui.scope_id().with("picture"), sense);
        let from = on_screen(&settings, self.shown_view);
        let framed = frame_with_mouse(ui, &response, from, (w, h), scale, mirror)
            .or_else(|| frame_with_keys(ui.ctx(), from, (w, h), mirror));
        if let Some(o) = framed {
            self.edit_settings(|cur| frame_by_hand(cur, o));
        }
        rect
    }
}

/// The choice of how long FerroCam may go unused before it quits.
fn quit_when_idle(ui: &mut egui::Ui, minutes: &mut u32) {
    ui.horizontal(|ui| {
        let label = ui.label("Quit when idle").id;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt("idle")
                .selected_text(idle::name(*minutes))
                .width(96.0)
                .show_ui(ui, |ui| {
                    for m in idle::CHOICES {
                        ui.selectable_value(minutes, m, idle::name(m));
                    }
                })
                .response
                .labelled_by(label);
        });
    })
    .response
    .on_hover_text(
        "Counts while the window is closed or minimized, nothing is recording \
         and no app is using the FerroCam camera.",
    );
}

/// A thin line between groups of controls.
fn line(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 9.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, theme::LINE),
    );
}

/// Text on a dark plate over the picture, wrapped to fit it.
fn message(ui: &egui::Ui, over: egui::Rect, align: egui::Align2, text: &str) {
    let over = over.shrink(16.0);
    let width = (over.width() - 24.0).clamp(40.0, 460.0);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout(text.into(), font, theme::TEXT, width);
    let plate = align.align_size_within_rect(galley.size() + egui::vec2(24.0, 14.0), over);
    let back = egui::Color32::from_black_alpha(190);
    ui.painter().rect_filled(plate, 9.0, back);
    ui.painter()
        .galley(plate.min + egui::vec2(12.0, 7.0), galley, theme::TEXT);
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
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::WINDOW.to_normalized_gamma_f32()
    }

    /// Runs whether or not the window is showing.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Closing the window hides it to the tray; Quit is in the tray menu.
        // A minimized window can be closed too (from the taskbar), and ui()
        // doesn't run then.
        if self.closes_to_tray(ctx) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            // winit skips that if it thinks the window is hidden already: it
            // doesn't know when a second launch has shown it again.
            if let Some(hwnd) = self.hwnd {
                crate::tray::hide_window(hwnd);
            }
            self.shared.visible.store(false, Ordering::Relaxed);
            // The tray's Quit may come long after this; keep the settings safe.
            self.save_if_due(true);
        }
        let minutes = self.shared.settings().quit_after_minutes;
        if minutes != 0 {
            // Every run uses up the last request, and nothing else wakes a
            // hidden or minimized window, so ask again before returning.
            ctx.request_repaint_after(IDLE_CHECK);
        }
        let now = Instant::now();
        if now < self.idle_check {
            return;
        }
        self.idle_check = now + IDLE_CHECK;
        if self.idle.time_is_up(self.shared.in_use(), minutes, now) {
            // The normal way out: it also takes the icon out of the tray.
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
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
        // While it closes to the tray, logic() has already marked it hidden.
        if self.hide_until.is_none() && !self.closes_to_tray(ui.ctx()) {
            // ui() runs while the window shows (also after a second launch
            // brought it forward from another process).
            let shown = self.hwnd.is_none_or(crate::tray::is_window_visible);
            self.shared.visible.store(shown, Ordering::Relaxed);
        }
        self.sync_camera();
        if let Some(t) = &self.tray {
            t.show_following(self.shared.settings().follow_face);
        }
        let window = ui.max_rect();
        ui.painter().rect_filled(window, 0.0, theme::WINDOW);
        let open = self.panel_open(window.width());
        let places = layout(window, open);
        let picture = self.preview(ui, places.picture, frame);
        self.notes(ui, picture);
        self.bar(ui, places.bar, open);
        if let Some(panel) = places.panel {
            ui.painter().rect_filled(panel, 0.0, theme::PANEL);
            // Clicks on the panel's background don't reach a picture under it.
            ui.interact(
                panel,
                ui.scope_id().with("panel"),
                egui::Sense::click_and_drag(),
            );
            let mut inside = panel.shrink(layout::MARGIN);
            let width = inside.width();
            // The scroll bar goes in the margin, not over the controls.
            inside.max.x = panel.right() - 2.0;
            ui.scope_builder(egui::UiBuilder::new().max_rect(inside), |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        self.controls(ui);
                    });
            });
        }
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
        s.wait_for_finishing();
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
    fn a_recording_still_being_written_counts_as_use() {
        let s = shared();
        assert!(s.in_use(), "the window is showing");
        s.visible.store(false, Ordering::Relaxed);
        assert!(!s.in_use());
        let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(0);
        let recorder = Recorder::with_encoder(4, 4, move |_rx| {
            let _ = gate_rx.recv();
            Ok(())
        });
        *s.recording.lock().unwrap() = Some(Recording {
            recorder,
            started: Instant::now(),
            path: PathBuf::from("clip.mp4"),
        });
        assert!(s.in_use());
        s.stop_recording_in_background();
        assert!(s.in_use(), "quitting now would cut the file short");
        gate_tx.send(()).unwrap();
        s.wait_for_finishing();
        assert!(!s.in_use());
    }

    fn frame_4x2() -> Frame {
        let mut f = Frame::new(4, 2);
        for (i, px) in f.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = i as u8;
        }
        f
    }

    #[test]
    fn sink_publishes_transformed_frames_while_visible() {
        let s = Arc::new(shared());
        s.settings.lock().unwrap().orientation.flip_h = true;
        let mut sink = frame_sink(s.clone());
        for _ in 0..3 {
            sink(&mut frame_4x2());
        }
        let l = s.latest.lock().unwrap().clone().expect("nothing published");
        assert_eq!(l.seq, 3);
        assert_eq!((l.full.width, l.full.height), (4, 2));
        assert_eq!(
            l.full.data[0], 3,
            "first pixel should be the flipped last one"
        );
    }

    #[test]
    fn sink_records_while_hidden_without_publishing() {
        let s = Arc::new(shared());
        s.visible.store(false, Ordering::Relaxed);
        let seen = start_fake_recording(&s, 4, 2);
        let mut sink = frame_sink(s.clone());
        for _ in 0..3 {
            sink(&mut frame_4x2());
        }
        assert!(s.latest.lock().unwrap().is_none(), "published while hidden");
        assert!(s.stop_recording().unwrap().starts_with("Saved"));
        assert_eq!(
            seen.lock().unwrap().len(),
            3,
            "hidden recording lost frames"
        );
        assert!(
            s.record_note.lock().unwrap().is_none(),
            "recording was stopped early"
        );
    }

    #[test]
    fn sink_does_nothing_visible_when_hidden_and_idle() {
        let s = Arc::new(shared());
        s.visible.store(false, Ordering::Relaxed);
        let mut sink = frame_sink(s.clone());
        sink(&mut frame_4x2());
        assert!(s.latest.lock().unwrap().is_none());
    }

    #[test]
    fn stop_reports_skipped_frames() {
        let s = shared();
        let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(0);
        let recorder = Recorder::with_encoder(4, 4, move |rx| {
            let _ = gate_rx.recv();
            for _ in rx {}
            Ok(())
        });
        *s.recording.lock().unwrap() = Some(Recording {
            recorder,
            started: Instant::now(),
            path: PathBuf::from("clip.mp4"),
        });
        for _ in 0..10 {
            s.record(&Arc::new(Frame::new(4, 4)));
        }
        gate_tx.send(()).unwrap();
        let msg = s.stop_recording().unwrap();
        assert!(msg.contains("2 frames skipped"), "{msg}");
    }

    #[test]
    fn stop_reports_a_failed_finish() {
        let s = shared();
        let recorder = Recorder::with_encoder(4, 4, |rx| {
            drop(rx);
            Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "disk full",
            ))
        });
        *s.recording.lock().unwrap() = Some(Recording {
            recorder,
            started: Instant::now(),
            path: PathBuf::from("clip.mp4"),
        });
        let msg = s.stop_recording().unwrap();
        assert!(
            msg.starts_with("Couldn't finish") && msg.contains("disk full"),
            "{msg}"
        );
    }

    #[test]
    fn a_recording_stopped_in_the_background_is_finished_before_exit() {
        let s = Arc::new(shared());
        let seen = Arc::new(Mutex::new(0));
        let seen2 = seen.clone();
        let recorder = Recorder::with_encoder(4, 4, move |rx| {
            for _ in rx {
                std::thread::sleep(Duration::from_millis(50)); // slow flush
                *seen2.lock().unwrap() += 1;
            }
            Ok(())
        });
        *s.recording.lock().unwrap() = Some(Recording {
            recorder,
            started: Instant::now(),
            path: PathBuf::from("clip.mp4"),
        });
        for _ in 0..4 {
            s.record(&Arc::new(Frame::new(4, 4)));
        }
        s.stop_recording_in_background();
        assert!(
            s.recording_busy(),
            "a finishing recording must still block shutdown"
        );
        let tmp = tempfile::tempdir().unwrap();
        on_end_session(&s, &tmp.path().join("settings.toml"));
        assert_eq!(*seen.lock().unwrap(), 4, "exit did not wait for the flush");
        assert!(!s.recording_busy());
        assert!(
            s.record_note
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|n| n.starts_with("Saved"))
        );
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
    fn screen_moves_scale_to_picture_pixels() {
        // Preview drawn at half size: 10 points on screen = 20 picture pixels.
        assert_eq!(
            screen_to_output(egui::vec2(10.0, -4.0), 0.5, false),
            (20.0, -8.0)
        );
    }

    #[test]
    fn a_mirrored_preview_follows_the_hand() {
        // The preview is drawn flipped, so a drag to the right moves the
        // picture left in its own pixels; that shows on screen as rightward.
        assert_eq!(
            screen_to_output(egui::vec2(10.0, 6.0), 1.0, true),
            (-10.0, 6.0)
        );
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

    /// Runs a piece of the window without a screen, one list of events per frame.
    fn drive(frames: Vec<Vec<egui::Event>>, mut content: impl FnMut(&mut egui::Ui)) {
        let ctx = egui::Context::default();
        for (i, events) in frames.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 300.0),
                )),
                time: Some(i as f64 / 30.0),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, &mut content);
            out.textures_delta.clear(); // nothing is drawn
        }
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click(x: f32, y: f32) -> Vec<Vec<egui::Event>> {
        let pos = egui::pos2(x, y);
        vec![
            vec![],
            vec![egui::Event::PointerMoved(pos)],
            vec![button(pos, true)],
            vec![button(pos, false)],
            vec![],
        ]
    }

    #[test]
    fn a_saved_view_is_kept_and_used_with_a_click() {
        let mut s = Settings::default();
        s.orientation.zoom = 2.5;
        s.follow_face = true;
        s.shot = Shot::Close;
        let saved = s.saved_view();
        // Click along the row until the first button is hit.
        let x = (0..300)
            .step_by(6)
            .map(|x| x as f32)
            .find(|&x| {
                drive(click(x, 10.0), |ui| saved_views(ui, &mut s));
                s.views.one.is_some()
            })
            .expect("a button saves the view");
        assert_eq!(s.views.one, Some(saved));

        s.use_view(Settings::default().saved_view());
        drive(click(x, 10.0), |ui| saved_views(ui, &mut s));
        assert_eq!(s.saved_view(), saved, "the same button brings it back");
        assert_eq!(s.views.one, Some(saved), "using a view doesn't change it");
        assert_eq!((s.views.two, s.views.three), (None, None));
    }

    #[test]
    fn dragging_takes_over_from_following_without_a_jump() {
        let own = Orientation {
            zoom: 4.0,
            pan_x: -1.0,
            ..Orientation::default()
        };
        let shown = Orientation {
            zoom: 2.0,
            pan_x: 0.25,
            ..Orientation::default()
        };
        let mut s = Settings {
            follow_face: true,
            orientation: own,
            ..Settings::default()
        };
        assert_eq!(on_screen(&s, shown), shown);
        let at = |x: f32| egui::pos2(x, 100.0);
        let events = vec![
            vec![],
            vec![egui::Event::PointerMoved(at(150.0))],
            vec![button(at(150.0), true)],
            vec![egui::Event::PointerMoved(at(170.0))],
            vec![egui::Event::PointerMoved(at(180.0))],
            vec![button(at(180.0), false)],
        ];
        drive(events, |ui| {
            let r = ui.allocate_response(egui::vec2(320.0, 180.0), egui::Sense::click_and_drag());
            let from = on_screen(&s, shown);
            if let Some(o) = frame_with_mouse(ui, &r, from, (320, 180), 1.0, false) {
                frame_by_hand(&mut s, o);
            }
        });
        assert!(!s.follow_face, "dragging ends following");
        assert_eq!(s.orientation.zoom, 2.0, "carries on from what is on screen");
        // At 2x, 320 pixels can move 160 each way; the drag was 30.
        let want = 0.25 - 30.0 / 160.0;
        assert!(
            (s.orientation.pan_x - want).abs() < 0.01,
            "{:?}",
            s.orientation
        );
    }

    fn press(key: egui::Key) -> Vec<Vec<egui::Event>> {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        vec![vec![event(true)], vec![event(false)]]
    }

    #[test]
    fn arrow_keys_move_the_picture_the_way_they_point() {
        let zoomed = Orientation {
            zoom: 2.0,
            ..Orientation::default()
        };
        let moved = |key, mirror| {
            let mut o = zoomed;
            drive(press(key), |ui| {
                o = frame_with_keys(ui.ctx(), o, (320, 180), mirror).unwrap_or(o);
            });
            o
        };
        let right = moved(egui::Key::ArrowRight, false);
        assert_eq!(right, zoomed.dragged((320, 180), (320, 180), 6.4, 0.0));
        assert!(
            right.pan_x < 0.0,
            "the view moves left as the picture goes right"
        );
        assert!(moved(egui::Key::ArrowRight, true).pan_x > 0.0);
        assert!(moved(egui::Key::ArrowDown, false).pan_y < 0.0);
        assert_eq!(moved(egui::Key::A, false), zoomed);
    }

    #[test]
    fn unticking_follow_brings_back_the_users_own_framing() {
        let own = Orientation {
            zoom: 1.5,
            ..Orientation::default()
        };
        let s = Settings {
            orientation: own,
            ..Settings::default()
        };
        assert_eq!(on_screen(&s, Orientation::default()), own);
    }
}
