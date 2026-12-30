//! Finds faces with Windows' own detector, on its own thread and on a small
//! copy of the picture, so the video never waits for it.

use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrocam_core::{FaceBox, Frame, Orientation, Rotation, render};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::FaceAnalysis::FaceDetector;
use windows::Storage::Streams::DataWriter;

use crate::capture::MfSession;

/// How often to look: more often while there is a face to follow.
const FOLLOW_EVERY: Duration = Duration::from_millis(120);
const SEARCH_EVERY: Duration = Duration::from_millis(250);

/// The longest side of the copy the detector looks at. The small one is three
/// times cheaper but misses faces far from the camera.
const SMALL: u32 = 320;
const LARGE: u32 = 640;
/// A face at least this tall (share of the picture) is found in the small copy.
const TALL_ENOUGH: f32 = 0.25;

/// A greyscale picture, one byte per pixel.
pub struct Gray {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Finds faces in one picture; boxes are fractions of it.
pub type Detect = Box<dyn FnMut(&Gray) -> Result<Vec<FaceBox>, String>>;

/// How the picture is turned; zoom and pan don't matter for finding faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Turn {
    flip_h: bool,
    flip_v: bool,
    rotation: Rotation,
}

impl Turn {
    fn of(o: &Orientation) -> Turn {
        Turn {
            flip_h: o.flip_h,
            flip_v: o.flip_v,
            rotation: o.rotation,
        }
    }

    /// Upside down or on its side compared with the webcam's own picture.
    fn is_turned(self) -> bool {
        self.flip_v || self.rotation != Rotation::R0
    }

    fn orientation(self) -> Orientation {
        Orientation {
            flip_h: self.flip_h,
            flip_v: self.flip_v,
            rotation: self.rotation,
            ..Orientation::default()
        }
    }

    /// A box found in the webcam's own picture, as seen after turning it.
    fn apply(self, f: FaceBox) -> FaceBox {
        let x = if self.flip_h { 1.0 - f.cx } else { f.cx };
        let y = if self.flip_v { 1.0 - f.cy } else { f.cy };
        let (cx, cy) = match self.rotation {
            Rotation::R0 => (x, y),
            Rotation::R90 => (1.0 - y, x),
            Rotation::R180 => (1.0 - x, 1.0 - y),
            Rotation::R270 => (y, 1.0 - x),
        };
        let (w, h) = match self.rotation {
            Rotation::R0 | Rotation::R180 => (f.w, f.h),
            Rotation::R90 | Rotation::R270 => (f.h, f.w),
        };
        FaceBox { cx, cy, w, h }
    }
}

struct Job {
    picture: Gray,
    turn: Turn,
    /// The picture is the webcam's own, not yet turned.
    raw: bool,
}

struct Found {
    faces: Vec<FaceBox>,
    turn: Turn,
    raw: bool,
}

/// The app's end of the face-finding thread. The thread starts with the first
/// picture and ends when this is dropped.
pub struct FaceFinder {
    make: Option<Box<dyn FnOnce() -> Result<Detect, String> + Send>>,
    jobs: Option<SyncSender<Job>>,
    found: Arc<Mutex<Option<Found>>>,
    problem: Arc<Mutex<Option<String>>>,
    next_look: Duration,
    /// Look at the webcam's own picture instead of the turned one.
    raw: bool,
}

impl FaceFinder {
    pub fn new(problem: Arc<Mutex<Option<String>>>) -> FaceFinder {
        FaceFinder::with_detector(problem, windows_detector)
    }

    /// `make` builds the detector on the finder's own thread.
    pub fn with_detector(
        problem: Arc<Mutex<Option<String>>>,
        make: impl FnOnce() -> Result<Detect, String> + Send + 'static,
    ) -> FaceFinder {
        FaceFinder {
            make: Some(Box::new(make)),
            jobs: None,
            found: Arc::new(Mutex::new(None)),
            problem,
            next_look: Duration::ZERO,
            raw: false,
        }
    }

    /// Hand over a webcam picture if it is time for another look and the last
    /// one is done. Never waits. `face_height` is the followed face's.
    pub fn offer(
        &mut self,
        frame: &Frame,
        o: &Orientation,
        face_height: Option<f32>,
        now: Duration,
    ) {
        if now < self.next_look {
            return;
        }
        self.start();
        let Some(jobs) = &self.jobs else { return };
        let turn = Turn::of(o);
        let raw = self.raw && turn.is_turned();
        let shown = if raw {
            Orientation::default()
        } else {
            turn.orientation()
        };
        let longest = if face_height.is_some_and(|h| h >= TALL_ENOUGH) {
            SMALL
        } else {
            LARGE
        };
        let job = Job {
            picture: small_copy(frame, &shown, longest),
            turn,
            raw,
        };
        match jobs.try_send(job) {
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => self.jobs = None,
        }
        self.next_look = now
            + if face_height.is_some() {
                FOLLOW_EVERY
            } else {
                SEARCH_EVERY
            };
    }

    /// The faces from the latest finished look, once. Looks at a picture that
    /// has been turned since are thrown away.
    pub fn take(&mut self, o: &Orientation) -> Option<Vec<FaceBox>> {
        let found = self.found.lock().ok()?.take()?;
        if found.turn != Turn::of(o) {
            return None;
        }
        if found.faces.is_empty() {
            // A picture turned for fun hides an upright face, and a webcam
            // mounted sideways needs the turned one: try the other next.
            self.raw = !found.raw;
        }
        let place = |f| if found.raw { found.turn.apply(f) } else { f };
        Some(found.faces.into_iter().map(place).collect())
    }

    fn start(&mut self) {
        let Some(make) = self.make.take() else { return };
        // One picture waits at most; the rest are skipped.
        let (tx, rx) = sync_channel::<Job>(1);
        let (found, problem) = (self.found.clone(), self.problem.clone());
        let thread = std::thread::Builder::new()
            .name("ferrocam-faces".into())
            .spawn(move || {
                let _com = MfSession::start();
                let ended = make().and_then(|detect| look_for_faces(rx, detect, &found));
                if let (Err(e), Ok(mut p)) = (ended, problem.lock()) {
                    *p = Some(e);
                }
            });
        self.jobs = thread.is_ok().then_some(tx);
    }
}

fn look_for_faces(
    jobs: Receiver<Job>,
    mut detect: Detect,
    found: &Mutex<Option<Found>>,
) -> Result<(), String> {
    for job in jobs {
        let faces = detect(&job.picture)?;
        if let Ok(mut f) = found.lock() {
            *f = Some(Found {
                faces,
                turn: job.turn,
                raw: job.raw,
            });
        }
    }
    Ok(())
}

/// The whole picture, turned as shown, at most `longest` pixels on its longest
/// side and never enlarged.
fn small_copy(frame: &Frame, o: &Orientation, longest: u32) -> Gray {
    let (w, h) = o.upright_size((frame.width, frame.height));
    let shrink = (longest as f32 / w.max(h).max(1) as f32).min(1.0);
    let size = |v: u32| ((v as f32 * shrink).round() as u32).max(1);
    let mut small = Frame::new(size(w), size(h));
    render(frame, o, &mut small);
    let luma = |&[b, g, r, _]: &[u8; 4]| {
        ((29 * b as u32 + 150 * g as u32 + 77 * r as u32 + 128) >> 8) as u8
    };
    Gray {
        width: small.width,
        height: small.height,
        data: small.data.as_chunks::<4>().0.iter().map(luma).collect(),
    }
}

/// Windows' built-in face detector. Offline; part of Windows 11.
fn windows_detector() -> Result<Detect, String> {
    let start = || {
        if !FaceDetector::IsSupported()? {
            return Ok(None);
        }
        FaceDetector::CreateAsync()?.join().map(Some)
    };
    let detector = start()
        .map_err(|e: windows::core::Error| format!("Windows' face detection didn't start: {e}"))?
        .ok_or("This version of Windows has no face detection.")?;
    Ok(Box::new(move |g| {
        detect(&detector, g).map_err(|e| format!("Windows' face detection stopped: {e}"))
    }))
}

fn detect(detector: &FaceDetector, g: &Gray) -> windows::core::Result<Vec<FaceBox>> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(&g.data)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        g.width as i32,
        g.height as i32,
    )?;
    let (w, h) = (g.width as f32, g.height as f32);
    let mut faces = Vec::new();
    for face in detector.DetectFacesAsync(&bitmap)?.join()? {
        let b = face.FaceBox()?;
        faces.push(FaceBox {
            cx: (b.X as f32 + b.Width as f32 / 2.0) / w,
            cy: (b.Y as f32 + b.Height as f32 / 2.0) / h,
            w: b.Width as f32 / w,
            h: b.Height as f32 / h,
        });
    }
    Ok(faces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const FACE: FaceBox = FaceBox {
        cx: 0.25,
        cy: 0.4,
        w: 0.1,
        h: 0.2,
    };

    fn no_problem() -> Arc<Mutex<Option<String>>> {
        Arc::new(Mutex::new(None))
    }

    fn finder(
        detect: impl FnMut(&Gray) -> Result<Vec<FaceBox>, String> + Send + 'static,
    ) -> FaceFinder {
        FaceFinder::with_detector(no_problem(), move || Ok(Box::new(detect) as Detect))
    }

    /// Offer pictures until one look is finished.
    fn look(
        f: &mut FaceFinder,
        frame: &Frame,
        o: &Orientation,
        at: &mut Duration,
    ) -> Option<Vec<FaceBox>> {
        *at += Duration::from_secs(1);
        f.offer(frame, o, None, *at);
        let deadline = Instant::now() + Duration::from_secs(5);
        while f.found.lock().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        f.take(o)
    }

    #[test]
    fn found_faces_come_back_once() {
        let mut f = finder(|_| Ok(vec![FACE]));
        let o = Orientation::default();
        let got = look(&mut f, &Frame::new(64, 36), &o, &mut Duration::default());
        assert_eq!(got, Some(vec![FACE]));
        assert_eq!(f.take(&o), None);
    }

    #[test]
    fn a_slow_detector_never_holds_up_the_video() {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let mut f = finder(move |_| {
            let _ = gate.recv();
            Ok(vec![])
        });
        let frame = Frame::new(64, 36);
        let started = Instant::now();
        for i in 1..50 {
            f.offer(
                &frame,
                &Orientation::default(),
                None,
                Duration::from_secs(i),
            );
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        drop(release);
    }

    #[test]
    fn it_looks_only_a_few_times_a_second() {
        let looks = Arc::new(Mutex::new(0));
        let counted = looks.clone();
        let mut f = finder(move |_| {
            *counted.lock().unwrap() += 1;
            Ok(vec![FACE])
        });
        for i in 1..=30u32 {
            let now = Duration::from_secs(1) + Duration::from_secs(1) * i / 30;
            f.offer(&Frame::new(64, 36), &Orientation::default(), Some(0.3), now);
            std::thread::sleep(Duration::from_millis(3));
        }
        let n = *looks.lock().unwrap();
        assert!((5..=9).contains(&n), "{n} looks in a second");
    }

    #[test]
    fn a_look_from_before_the_picture_was_turned_is_dropped() {
        let mut f = finder(|_| Ok(vec![FACE]));
        f.offer(
            &Frame::new(64, 36),
            &Orientation::default(),
            None,
            Duration::from_secs(1),
        );
        while f.found.lock().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let turned = Orientation {
            rotation: Rotation::R90,
            ..Orientation::default()
        };
        assert_eq!(f.take(&turned), None);
    }

    #[test]
    fn a_big_face_is_looked_for_in_a_smaller_copy() {
        let frame = Frame::new(1280, 720);
        let sizes = Arc::new(Mutex::new(Vec::new()));
        for (height, want) in [(Some(0.4), 320), (Some(0.1), 640), (None, 640)] {
            let seen = sizes.clone();
            let mut f = finder(move |g| {
                seen.lock().unwrap().push((g.width, g.height));
                Ok(vec![])
            });
            f.offer(
                &frame,
                &Orientation::default(),
                height,
                Duration::from_secs(1),
            );
            while f.found.lock().unwrap().is_none() {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(sizes.lock().unwrap().pop(), Some((want, want * 9 / 16)));
        }
    }

    /// A webcam picture with one bright spot, and a "detector" that finds the
    /// spot only when the picture has the wanted shape.
    fn spot_frame() -> Frame {
        let mut f = Frame::new(64, 32);
        for y in 6..10 {
            for x in 12..16 {
                f.data[(y * 64 + x) * 4..][..4].fill(255);
            }
        }
        f
    }

    fn find_spot(g: &Gray) -> Vec<FaceBox> {
        let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
        for (i, &v) in g.data.iter().enumerate() {
            let v = v as f32;
            sx += ((i as u32 % g.width) as f32 + 0.5) * v;
            sy += ((i as u32 / g.width) as f32 + 0.5) * v;
            n += v;
        }
        vec![FaceBox {
            cx: sx / n / g.width as f32,
            cy: sy / n / g.height as f32,
            w: 4.0 / g.width as f32,
            h: 4.0 / g.height as f32,
        }]
    }

    #[test]
    fn a_face_found_in_the_webcams_own_picture_is_placed_in_the_turned_one() {
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            for (flip_h, flip_v) in [(false, true), (true, true), (true, false), (false, false)] {
                let o = Orientation {
                    rotation,
                    flip_h,
                    flip_v,
                    ..Orientation::default()
                };
                // Found by looking at the turned picture...
                let turned = find_spot(&small_copy(&spot_frame(), &o, 64))[0];
                // ...and by mapping the box from the webcam's own.
                let raw = find_spot(&small_copy(&spot_frame(), &Orientation::default(), 64))[0];
                let mapped = Turn::of(&o).apply(raw);
                for (a, b) in [
                    (turned.cx, mapped.cx),
                    (turned.cy, mapped.cy),
                    (turned.w, mapped.w),
                    (turned.h, mapped.h),
                ] {
                    assert!((a - b).abs() < 0.01, "{o:?}: {turned:?} {mapped:?}");
                }
            }
        }
    }

    #[test]
    fn both_the_turned_and_the_webcams_own_picture_are_tried() {
        // The detector only recognises the webcam's own (wide) picture.
        let mut f = finder(|g| {
            Ok(if g.width > g.height {
                find_spot(g)
            } else {
                vec![]
            })
        });
        let o = Orientation {
            rotation: Rotation::R90,
            ..Orientation::default()
        };
        let mut at = Duration::ZERO;
        assert_eq!(look(&mut f, &spot_frame(), &o, &mut at), Some(vec![]));
        for _ in 0..3 {
            let got = look(&mut f, &spot_frame(), &o, &mut at).unwrap();
            assert_eq!(got.len(), 1, "keeps using the picture that worked");
            assert!((got[0].cx - 0.75).abs() < 0.01 && (got[0].cy - 0.21875).abs() < 0.01);
        }
    }

    #[test]
    fn a_detector_that_does_not_start_is_reported() {
        let problem = no_problem();
        let mut f = FaceFinder::with_detector(problem.clone(), || Err("no detector".into()));
        for i in 1..20 {
            f.offer(
                &Frame::new(8, 8),
                &Orientation::default(),
                None,
                Duration::from_secs(i),
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(problem.lock().unwrap().as_deref(), Some("no detector"));
    }

    #[test]
    fn windows_finds_no_face_in_a_blank_picture() {
        let problem = no_problem();
        let mut f = FaceFinder::new(problem.clone());
        let got = look(
            &mut f,
            &Frame::new(1280, 720),
            &Orientation::default(),
            &mut Duration::default(),
        );
        assert_eq!(*problem.lock().unwrap(), None);
        assert_eq!(got, Some(vec![]));
    }
}
