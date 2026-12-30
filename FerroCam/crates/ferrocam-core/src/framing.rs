//! "Follow my face": turns the faces found in the picture into a view that
//! glides to keep one of them centred.
//!
//! Positions are fractions (0 to 1) of the whole upright picture: the webcam
//! picture after flips and rotation, before any zoom or crop.

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::tone::Tone;
use crate::transform::Orientation;

/// A face: its centre and size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
}

/// What the view points at: its centre, and the zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub cx: f32,
    pub cy: f32,
    pub zoom: f32,
}

impl Aim {
    /// The whole picture.
    pub const WIDE: Aim = Aim {
        cx: 0.5,
        cy: 0.5,
        zoom: 1.0,
    };
}

/// How closely to frame the face.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Shot {
    Wide,
    #[default]
    Medium,
    Close,
}

impl Shot {
    pub const ALL: [Shot; 3] = [Shot::Wide, Shot::Medium, Shot::Close];

    pub fn name(self) -> &'static str {
        match self {
            Shot::Wide => "Wide",
            Shot::Medium => "Medium",
            Shot::Close => "Close",
        }
    }

    /// The face's height as a share of the frame, and the least zoom, which
    /// leaves room to move the picture when the face is already big.
    fn framing(self) -> (f32, f32) {
        match self {
            Shot::Wide => (0.26, 1.2),
            Shot::Medium => (0.36, 1.4),
            Shot::Close => (0.50, 1.7),
        }
    }
}

/// Unknown values map to the default so one bad setting never resets the rest.
impl<'de> Deserialize<'de> for Shot {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Text(t) => Shot::ALL
                .into_iter()
                .find(|s| s.name().eq_ignore_ascii_case(&t))
                .unwrap_or_default(),
            Raw::Other(_) => Shot::default(),
        })
    }
}

/// Everything that decides how the picture looks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub orientation: Orientation,
    pub tone: Tone,
    /// Where "Follow my face" points; replaces the orientation's zoom and pan.
    pub aim: Option<Aim>,
}

impl Look {
    /// The orientation to render with for one output size. The aim is turned
    /// into zoom and pan per output, so the face is centred in all of them.
    pub fn orientation_for(&self, src: (u32, u32), out: (u32, u32)) -> Orientation {
        match self.aim {
            Some(a) => self.orientation.aimed_at(src, out, a),
            None => self.orientation,
        }
    }
}

/// Zooming in further than this only magnifies blur.
const MAX_FOLLOW_ZOOM: f32 = 3.0;
/// The face sits a touch above the middle, leaving the shoulders in view.
const FACE_HEIGHT_IN_FRAME: f32 = 0.46;
/// Movements smaller than this share of the frame are ignored.
const DEAD_ZONE: f32 = 0.05;
/// Size changes smaller than this ratio are ignored.
const SIZE_DEAD_ZONE: f32 = 1.18;
/// How long to hold still after the face disappears.
const HOLD: Duration = Duration::from_secs(2);
/// A face shorter than this share of the picture has to move before it is
/// followed: photos on the wall are small and still.
const SMALL_FACE: f32 = 0.15;
/// Moving this far, in face sizes, tells a person from a photo.
const REAL_MOVEMENT: f32 = 0.15;
/// A face this much bigger takes over from one that has never moved, such as
/// a poster, once it has been there for `TAKEOVER`.
const MUCH_BIGGER: f32 = 1.6;
const TAKEOVER: Duration = Duration::from_secs(1);
/// How quickly the view glides: higher is faster (it settles in about 5 / this seconds).
const GLIDE: f32 = 4.0;

/// Keeps track of one face and glides the view after it.
#[derive(Default)]
pub struct Framer {
    /// The face being followed, smoothed, and when it was last seen.
    face: Option<(FaceBox, Duration)>,
    /// Where the followed face started, until it moves away from there.
    never_moved: Option<FaceBox>,
    /// A face that may be followed next: how it was first and last seen.
    candidate: Option<(FaceBox, FaceBox)>,
    /// A much bigger face than the followed one, and since when.
    rival: Option<(FaceBox, Duration)>,
    /// The face as it was when the view last decided to move.
    anchor: Option<FaceBox>,
    motion: Option<Motion>,
}

struct Motion {
    at: [f32; 3],
    speed: [f32; 3],
    time: Duration,
}

/// Whether `b` can be the same face as `a`, one look later.
fn same_face(a: &FaceBox, b: &FaceBox) -> bool {
    let reach = 1.5;
    let ratio = b.h / a.h;
    (a.cx - b.cx).abs() < a.w * reach
        && (a.cy - b.cy).abs() < a.h * reach
        && (0.5..2.0).contains(&ratio)
}

fn distance(a: &FaceBox, b: &FaceBox) -> f32 {
    ((a.cx - b.cx) / a.w).hypot((a.cy - b.cy) / a.h)
}

impl Framer {
    /// Forget everything: the picture was turned, or following starts anew.
    pub fn reset(&mut self) {
        *self = Framer::default();
    }

    /// Whether a face is being followed right now.
    pub fn following(&self) -> bool {
        self.face.is_some()
    }

    /// The height of the followed face.
    pub fn face_height(&self) -> Option<f32> {
        self.face.map(|(f, _)| f.h)
    }

    /// The faces found in one look at the picture.
    pub fn faces(&mut self, found: &[FaceBox], now: Duration) {
        let usable = found.iter().copied().filter(|f| {
            [f.cx, f.cy, f.w, f.h].iter().all(|v| v.is_finite()) && f.w > 0.0 && f.h > 0.0
        });
        let biggest = usable
            .clone()
            .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)));
        self.expire(now);
        if let Some((face, _)) = self.face {
            let next = usable
                .filter(|f| same_face(&face, f))
                .min_by(|a, b| distance(&face, a).total_cmp(&distance(&face, b)));
            if let Some(f) = next {
                // Sizes jitter more than positions, so they are smoothed more.
                let mix = |old: f32, new: f32, share: f32| old + (new - old) * share;
                let smoothed = FaceBox {
                    cx: mix(face.cx, f.cx, 0.6),
                    cy: mix(face.cy, f.cy, 0.6),
                    w: mix(face.w, f.w, 0.3),
                    h: mix(face.h, f.h, 0.3),
                };
                self.face = Some((smoothed, now));
                if self
                    .never_moved
                    .is_some_and(|start| distance(&start, &smoothed) > REAL_MOVEMENT)
                {
                    self.never_moved = None;
                }
            }
            self.consider_rival(face, biggest, now);
            return;
        }
        // Follow a new face only once it shows up twice in a row: the
        // detector now and then sees one in a curtain.
        let Some(f) = biggest else {
            self.candidate = None;
            return;
        };
        match self.candidate {
            Some((first, last)) if same_face(&last, &f) => {
                if f.h >= SMALL_FACE || distance(&first, &f) > REAL_MOVEMENT {
                    self.follow(f, now);
                } else {
                    self.candidate = Some((first, f));
                }
            }
            _ => self.candidate = Some((f, f)),
        }
    }

    fn follow(&mut self, f: FaceBox, now: Duration) {
        self.face = Some((f, now));
        self.never_moved = Some(f);
        self.candidate = None;
        self.rival = None;
    }

    fn consider_rival(&mut self, followed: FaceBox, biggest: Option<FaceBox>, now: Duration) {
        let rival =
            biggest.filter(|f| self.never_moved.is_some() && f.h > followed.h * MUCH_BIGGER);
        self.rival = match (rival, self.rival) {
            (Some(f), Some((last, since))) if same_face(&last, &f) => {
                if now.saturating_sub(since) >= TAKEOVER {
                    self.follow(f, now);
                    return;
                }
                Some((f, since))
            }
            (Some(f), _) => Some((f, now)),
            (None, _) => None,
        };
    }

    fn expire(&mut self, now: Duration) {
        if self
            .face
            .is_some_and(|(_, seen)| now.saturating_sub(seen) > HOLD)
        {
            self.face = None;
            self.never_moved = None;
            self.rival = None;
            self.anchor = None;
        }
    }

    /// The view for the frame shown at `now`. The first view is `start`; from
    /// there it glides. `visible` is the share of the picture's width and
    /// height that fits the frame at 1x.
    pub fn step(&mut self, start: Aim, shot: Shot, visible: (f32, f32), now: Duration) -> Aim {
        self.expire(now);
        let goal = self.goal(shot, visible);
        // Zoom glides on a log scale, so in and out feel the same.
        let goal = [goal.cx, goal.cy, goal.zoom.ln()];
        let m = self.motion.get_or_insert(Motion {
            at: [start.cx, start.cy, start.zoom.max(1.0).ln()],
            speed: [0.0; 3],
            time: now,
        });
        // After a pause, carry on from here instead of leaping ahead.
        let dt = now.saturating_sub(m.time).as_secs_f32().min(0.1);
        m.time = now;
        let fade = (-GLIDE * dt).exp();
        for ((at, speed), goal) in m.at.iter_mut().zip(&mut m.speed).zip(goal) {
            // A critically damped spring: eases in and out, never overshoots.
            let off = *at - goal;
            let push = *speed + GLIDE * off;
            *at = goal + (off + push * dt) * fade;
            *speed = (*speed - GLIDE * push * dt) * fade;
        }
        Aim {
            cx: m.at[0],
            cy: m.at[1],
            zoom: m.at[2].exp(),
        }
    }

    fn goal(&mut self, shot: Shot, visible: (f32, f32)) -> Aim {
        let Some((face, _)) = self.face else {
            return Aim::WIDE;
        };
        let zoom_for = |f: &FaceBox| {
            let (share, least) = shot.framing();
            (share * visible.1 / f.h).clamp(least, MAX_FOLLOW_ZOOM)
        };
        let moved = self.anchor.is_none_or(|a| {
            let zoom = zoom_for(&a);
            let ratio = face.h / a.h;
            (face.cx - a.cx).abs() * zoom / visible.0 > DEAD_ZONE
                || (face.cy - a.cy).abs() * zoom / visible.1 > DEAD_ZONE
                || !(1.0 / SIZE_DEAD_ZONE..SIZE_DEAD_ZONE).contains(&ratio)
        });
        if moved {
            self.anchor = Some(face);
        }
        let target = self.anchor.unwrap_or(face);
        let zoom = zoom_for(&target);
        // Stay inside the picture, so the view never waits at an edge.
        let within = |c: f32, visible: f32| {
            let half = (visible / zoom / 2.0).min(0.5);
            c.clamp(half, 1.0 - half)
        };
        let below_middle = (0.5 - FACE_HEIGHT_IN_FRAME) * visible.1 / zoom;
        Aim {
            cx: within(target.cx, visible.0),
            cy: within(target.cy + below_middle, visible.1),
            zoom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;
    use crate::transform::{Rotation, render};

    const FULL: (f32, f32) = (1.0, 1.0);

    fn face(cx: f32, cy: f32, h: f32) -> FaceBox {
        FaceBox {
            cx,
            cy,
            w: h * 9.0 / 16.0,
            h,
        }
    }

    /// Runs a framer the way the app does: 30 frames a second, 8 looks.
    struct Sim {
        framer: Framer,
        frame: u32,
        path: Vec<Aim>,
    }

    impl Sim {
        fn new() -> Sim {
            Sim {
                framer: Framer::default(),
                frame: 0,
                path: Vec::new(),
            }
        }

        fn now(&self) -> Duration {
            Duration::from_secs(1) * self.frame / 30
        }

        fn run(&mut self, secs: f32, shot: Shot, faces: &[FaceBox]) -> Aim {
            for _ in 0..(secs * 30.0) as u32 {
                self.frame += 1;
                if self.frame.is_multiple_of(4) {
                    self.framer.faces(faces, self.now());
                }
                let aim = self.framer.step(Aim::WIDE, shot, FULL, self.now());
                self.path.push(aim);
            }
            *self.path.last().unwrap()
        }
    }

    /// Where `f` lands in the frame, as fractions of it.
    fn on_screen(f: FaceBox, a: Aim) -> (f32, f32) {
        (0.5 + (f.cx - a.cx) * a.zoom, 0.5 + (f.cy - a.cy) * a.zoom)
    }

    #[test]
    fn an_off_centre_face_ends_up_centred() {
        let f = face(0.35, 0.55, 0.2);
        let (x, y) = on_screen(f, Sim::new().run(3.0, Shot::Medium, &[f]));
        assert!((x - 0.5).abs() < 0.01, "x {x}");
        assert!((y - FACE_HEIGHT_IN_FRAME).abs() < 0.01, "y {y}");
    }

    #[test]
    fn a_closer_shot_zooms_in_more() {
        let f = face(0.5, 0.5, 0.2);
        let zooms = Shot::ALL.map(|s| Sim::new().run(3.0, s, &[f]).zoom);
        assert!(zooms[0] < zooms[1] && zooms[1] < zooms[2], "{zooms:?}");
        let height = 0.2 * zooms[1];
        assert!((height - 0.36).abs() < 0.01, "face fills {height}");
    }

    #[test]
    fn a_big_face_still_leaves_room_to_follow() {
        let zoom = Sim::new()
            .run(3.0, Shot::Medium, &[face(0.5, 0.5, 0.6)])
            .zoom;
        assert!((zoom - 1.4).abs() < 0.01, "{zoom}");
    }

    #[test]
    fn a_far_face_is_not_magnified_into_mush() {
        let mut s = Sim::new();
        s.run(1.0, Shot::Close, &[face(0.48, 0.5, 0.05)]);
        let zoom = s.run(4.0, Shot::Close, &[face(0.5, 0.5, 0.05)]).zoom;
        assert!((zoom - MAX_FOLLOW_ZOOM).abs() < 0.01, "{zoom}");
    }

    #[test]
    fn small_movements_are_ignored() {
        let mut s = Sim::new();
        let before = s.run(4.0, Shot::Medium, &[face(0.5, 0.5, 0.2)]);
        for d in [0.01, -0.012, 0.008, -0.01] {
            s.run(0.5, Shot::Medium, &[face(0.5 + d, 0.5 - d, 0.2 + d)]);
        }
        let after = *s.path.last().unwrap();
        assert!((before.cx - after.cx).abs() < 0.001, "{before:?} {after:?}");
        assert!(
            (before.zoom - after.zoom).abs() < 0.01,
            "{before:?} {after:?}"
        );
    }

    #[test]
    fn the_view_glides_without_jumps_or_overshoot() {
        let mut s = Sim::new();
        s.run(3.0, Shot::Close, &[face(0.4, 0.5, 0.2)]);
        let from = s.path.len();
        let end = s.run(3.0, Shot::Close, &[face(0.6, 0.5, 0.2)]);
        for w in s.path.windows(2) {
            assert!((w[1].cx - w[0].cx).abs() < 0.02, "jump {w:?}");
            assert!((w[1].zoom / w[0].zoom).ln().abs() < 0.08, "zoom jump {w:?}");
        }
        assert!(s.path[from..].iter().all(|a| a.cx <= end.cx + 0.002));
    }

    #[test]
    fn a_single_false_alarm_moves_nothing() {
        let mut s = Sim::new();
        s.framer.faces(&[face(0.8, 0.2, 0.3)], s.now());
        assert_eq!(s.run(1.0, Shot::Medium, &[]), Aim::WIDE);
    }

    #[test]
    fn someone_else_walking_in_changes_nothing() {
        let me = face(0.4, 0.5, 0.25);
        let mut s = Sim::new();
        s.run(1.0, Shot::Medium, &[face(0.43, 0.5, 0.25)]);
        let alone = s.run(3.0, Shot::Medium, &[me]);
        // Bigger, and on the other side.
        let both = s.run(3.0, Shot::Medium, &[face(0.85, 0.5, 0.45), me]);
        assert!((alone.cx - both.cx).abs() < 0.001, "{alone:?} {both:?}");
        // Looking away for a second while they are still there.
        let gone = s.run(1.0, Shot::Medium, &[face(0.85, 0.5, 0.45)]);
        assert!((alone.cx - gone.cx).abs() < 0.001, "{alone:?} {gone:?}");
    }

    #[test]
    fn a_photo_on_the_wall_is_not_followed() {
        let mut s = Sim::new();
        for wobble in [0.0, 0.002, -0.002, 0.001] {
            s.run(1.0, Shot::Medium, &[face(0.8 + wobble, 0.25, 0.11)]);
        }
        assert_eq!(*s.path.last().unwrap(), Aim::WIDE);
    }

    #[test]
    fn leaving_does_not_send_the_view_to_a_photo() {
        let photo = face(0.8, 0.25, 0.11);
        let mut s = Sim::new();
        s.run(3.0, Shot::Medium, &[photo, face(0.4, 0.5, 0.4)]);
        let aim = s.run(6.0, Shot::Medium, &[photo]);
        assert!((aim.zoom - 1.0).abs() < 0.01, "{aim:?}");
    }

    #[test]
    fn a_person_far_away_is_followed_once_they_move() {
        let mut s = Sim::new();
        s.run(1.0, Shot::Medium, &[face(0.3, 0.5, 0.1)]);
        let aim = s.run(3.0, Shot::Medium, &[face(0.32, 0.5, 0.1)]);
        assert!(aim.zoom > 2.0 && (aim.cx - 0.32).abs() < 0.02, "{aim:?}");
    }

    #[test]
    fn a_person_takes_over_from_a_big_poster() {
        let poster = face(0.8, 0.3, 0.2);
        let mut s = Sim::new();
        s.run(3.0, Shot::Medium, &[poster]);
        let aim = s.run(4.0, Shot::Medium, &[poster, face(0.4, 0.5, 0.4)]);
        assert!((aim.cx - 0.4).abs() < 0.02, "{aim:?}");
    }

    #[test]
    fn a_lost_face_holds_then_eases_out() {
        let mut s = Sim::new();
        let framed = s.run(3.0, Shot::Medium, &[face(0.35, 0.5, 0.2)]);
        let held = s.run(1.8, Shot::Medium, &[]);
        assert!((framed.zoom - held.zoom).abs() < 0.01, "moved too early");
        let out = s.run(3.0, Shot::Medium, &[]);
        assert!((out.zoom - 1.0).abs() < 0.01, "{out:?}");
        assert!(!s.framer.following());
    }

    #[test]
    fn another_person_is_followed_once_the_first_is_gone() {
        let mut s = Sim::new();
        s.run(3.0, Shot::Medium, &[face(0.3, 0.5, 0.2)]);
        let aim = s.run(6.0, Shot::Medium, &[face(0.7, 0.5, 0.2)]);
        assert!((aim.cx - 0.7).abs() < 0.02, "{aim:?}");
    }

    #[test]
    fn a_walk_across_the_room_is_followed() {
        let mut s = Sim::new();
        s.run(2.0, Shot::Medium, &[face(0.3, 0.5, 0.2)]);
        for i in 0..20 {
            let f = face(0.3 + i as f32 * 0.02, 0.5, 0.2);
            let aim = s.run(0.14, Shot::Medium, &[f]);
            let (x, _) = on_screen(f, aim);
            assert!((0.1..0.9).contains(&x), "left the frame at step {i}: {x}");
        }
    }

    #[test]
    fn a_pause_in_the_video_does_not_make_the_view_leap() {
        let mut s = Sim::new();
        let f = [face(0.3, 0.5, 0.2)];
        s.run(0.4, Shot::Medium, &f);
        let before = *s.path.last().unwrap();
        s.frame += 30; // one second without frames
        let after = s.framer.step(Aim::WIDE, Shot::Medium, FULL, s.now());
        assert!((after.cx - before.cx).abs() < 0.05, "{before:?} {after:?}");
    }

    #[test]
    fn it_starts_from_the_view_already_on_screen() {
        let start = Aim {
            cx: 0.6,
            cy: 0.4,
            zoom: 2.0,
        };
        let first = Framer::default().step(start, Shot::Medium, FULL, Duration::ZERO);
        assert!((first.cx - 0.6).abs() < 1e-4 && (first.zoom - 2.0).abs() < 1e-3);
    }

    #[test]
    fn nonsense_from_the_detector_is_ignored() {
        let bad = FaceBox {
            cx: f32::NAN,
            cy: 0.5,
            w: 0.0,
            h: 0.0,
        };
        assert_eq!(Sim::new().run(1.0, Shot::Medium, &[bad]), Aim::WIDE);
    }

    /// Paint a dot where the face is and check that following it brings the
    /// dot to the middle of every output, however the picture is turned.
    #[test]
    fn the_face_is_centred_in_every_output_and_rotation() {
        for (w, h) in [(640u32, 360u32), (640, 480)] {
            for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                for flip_h in [false, true] {
                    let orientation = Orientation {
                        rotation,
                        flip_h,
                        ..Orientation::default()
                    };
                    let mut src = Frame::new(w, h);
                    let (dot_x, dot_y) = (w * 9 / 20, h * 11 / 20);
                    for y in dot_y - 4..dot_y + 4 {
                        for x in dot_x - 4..dot_x + 4 {
                            src.data[((y * w + x) * 4) as usize] = 255;
                        }
                    }
                    // Find the dot in the whole upright picture.
                    let (uw, uh) = orientation.upright_size((w, h));
                    let mut upright = Frame::new(uw, uh);
                    render(&src, &orientation, &mut upright);
                    let (ux, uy) = dot(&upright);
                    let look = Look {
                        orientation,
                        aim: Some(Aim {
                            cx: ux / uw as f32,
                            cy: uy / uh as f32,
                            zoom: 2.0,
                        }),
                        ..Look::default()
                    };
                    for out in [(w, h), (1280, 720)] {
                        let mut f = Frame::new(out.0, out.1);
                        render(&src, &look.orientation_for((w, h), out), &mut f);
                        let (x, y) = dot(&f);
                        let (x, y) = (x / out.0 as f32, y / out.1 as f32);
                        assert!(
                            (x - 0.5).abs() < 0.02 && (y - 0.5).abs() < 0.02,
                            "{w}x{h} {rotation:?} flip={flip_h} out {out:?}: ({x}, {y})"
                        );
                    }
                }
            }
        }
    }

    fn dot(f: &Frame) -> (f32, f32) {
        let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
        for (i, p) in f.data.as_chunks::<4>().0.iter().enumerate() {
            let v = p[0] as f32;
            sx += (i % f.width as usize) as f32 * v;
            sy += (i / f.width as usize) as f32 * v;
            n += v;
        }
        assert!(n > 0.0, "the dot is out of view");
        (sx / n + 0.5, sy / n + 0.5)
    }
}
