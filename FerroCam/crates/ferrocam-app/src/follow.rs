//! "Follow my face" on the capture thread: hands pictures to the face finder
//! and moves the view after the face it reports.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrocam_core::{Aim, Frame, Framer, Orientation, Rotation, Shot};

use crate::face::FaceFinder;

/// The picture's size and how it is turned. When this changes, earlier face
/// positions mean nothing.
type Shape = (u32, u32, bool, bool, Rotation);

pub struct Follower {
    framer: Framer,
    /// Only exists while following, so its thread and memory go away after.
    finder: Option<FaceFinder>,
    shape: Option<Shape>,
    /// Why faces can't be found, for the window to show.
    problem: Arc<Mutex<Option<String>>>,
    make: fn(Arc<Mutex<Option<String>>>) -> FaceFinder,
}

impl Follower {
    pub fn new(problem: Arc<Mutex<Option<String>>>) -> Follower {
        Follower {
            framer: Framer::default(),
            finder: None,
            shape: None,
            problem,
            make: FaceFinder::new,
        }
    }

    /// Stop following and forget the face.
    pub fn stop(&mut self) {
        if self.finder.take().is_some() {
            self.framer.reset();
            self.shape = None;
            if let Ok(mut p) = self.problem.lock() {
                *p = None;
            }
        }
    }

    /// Whether a face is being followed right now.
    pub fn has_face(&self) -> bool {
        self.framer.following()
    }

    /// Where to look for this frame, shown at `now` on any steady clock.
    pub fn aim(&mut self, frame: &Frame, o: &Orientation, shot: Shot, now: Duration) -> Aim {
        let size = (frame.width, frame.height);
        // Glide in from the view on screen, or from the whole picture if that
        // view was just turned.
        let start = if self.shape.is_none() {
            o.aim(size, size)
        } else {
            Aim::WIDE
        };
        let shape = (size.0, size.1, o.flip_h, o.flip_v, o.rotation);
        if self.shape.replace(shape) != Some(shape) {
            self.framer.reset();
        }
        let finder = self
            .finder
            .get_or_insert_with(|| (self.make)(self.problem.clone()));
        if let Some(faces) = finder.take(o) {
            self.framer.faces(&faces, now);
        }
        finder.offer(frame, o, self.framer.face_height(), now);
        self.framer
            .step(start, shot, o.visible_at_1x(size, size), now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::Detect;
    use ferrocam_core::FaceBox;

    fn face_on_the_left(problem: Arc<Mutex<Option<String>>>) -> FaceFinder {
        FaceFinder::with_detector(problem, || {
            Ok(Box::new(|_: &_| {
                Ok(vec![FaceBox {
                    cx: 0.3,
                    cy: 0.5,
                    w: 0.1,
                    h: 0.2,
                }])
            }) as Detect)
        })
    }

    fn follower() -> Follower {
        Follower {
            make: face_on_the_left,
            ..Follower::new(Arc::new(Mutex::new(None)))
        }
    }

    fn run(f: &mut Follower, o: &Orientation, from: u32, frames: u32) -> Aim {
        let frame = Frame::new(64, 36);
        let mut aim = Aim::WIDE;
        for i in from..from + frames {
            aim = f.aim(&frame, o, Shot::Medium, Duration::from_secs(1) * i / 30);
            std::thread::sleep(Duration::from_millis(1));
        }
        aim
    }

    #[test]
    fn it_moves_to_the_face() {
        let mut f = follower();
        let aim = run(&mut f, &Orientation::default(), 30, 150);
        assert!(f.has_face());
        assert!((aim.zoom - 1.8).abs() < 0.1, "{aim:?}");
        assert!((aim.cx - 0.3).abs() < 0.03, "{aim:?}");
    }

    #[test]
    fn it_glides_in_from_the_users_own_view() {
        let own = Orientation {
            zoom: 3.0,
            pan_x: 1.0,
            ..Orientation::default()
        };
        let aim = run(&mut follower(), &own, 30, 1);
        assert!((aim.zoom - 3.0).abs() < 0.01, "{aim:?}");
    }

    #[test]
    fn turning_the_picture_starts_over_from_the_whole_picture() {
        let mut f = follower();
        run(&mut f, &Orientation::default(), 30, 150);
        let turned = Orientation {
            flip_h: true,
            ..Orientation::default()
        };
        let aim = run(&mut f, &turned, 180, 1);
        assert_eq!(aim, Aim::WIDE);
    }

    #[test]
    fn stopping_forgets_the_face_and_the_problem() {
        let mut f = follower();
        run(&mut f, &Orientation::default(), 30, 60);
        *f.problem.lock().unwrap() = Some("old".into());
        f.stop();
        assert!(!f.has_face());
        assert_eq!(*f.problem.lock().unwrap(), None);
    }
}
