//! Persistent user settings (`%APPDATA%\FerroCam\settings.toml`).

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::framing::Shot;
use crate::tone::Tone;
use crate::transform::Orientation;

/// A framing kept for later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedView {
    pub follow_face: bool,
    pub shot: Shot,
    pub orientation: Orientation,
}

/// The three saved views (TOML has no way to write an empty list entry).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Views {
    pub one: Option<SavedView>,
    pub two: Option<SavedView>,
    pub three: Option<SavedView>,
}

impl Views {
    pub fn slots(&mut self) -> [&mut Option<SavedView>; 3] {
        [&mut self.one, &mut self.two, &mut self.three]
    }
}

/// Everything FerroCam remembers between sessions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub orientation: Orientation,
    pub preview_mirror: bool,
    pub camera_id: Option<String>,
    pub start_with_windows: bool,
    /// Keep the face centred; `orientation` keeps the user's own zoom and pan.
    pub follow_face: bool,
    pub shot: Shot,
    pub tone: Tone,
    /// Smooth away the webcam's compression squares and blotches.
    pub clean_up: bool,
    /// Lift shadows and restore contrast.
    pub auto_light: bool,
    /// Show the settings beside the picture.
    pub show_panel: bool,
    /// Quit after this many minutes of not being used; 0 is never.
    pub quit_after_minutes: u32,
    pub views: Views,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            orientation: Orientation::default(),
            preview_mirror: false,
            camera_id: None,
            start_with_windows: false,
            follow_face: false,
            shot: Shot::default(),
            tone: Tone::default(),
            clean_up: true,
            auto_light: true,
            show_panel: true,
            quit_after_minutes: 0,
            views: Views::default(),
        }
    }
}

impl Settings {
    /// What is needed to come back to the current framing.
    pub fn saved_view(&self) -> SavedView {
        SavedView {
            follow_face: self.follow_face,
            shot: self.shot,
            orientation: self.orientation,
        }
    }

    pub fn use_view(&mut self, v: SavedView) {
        self.follow_face = v.follow_face;
        self.shot = v.shot;
        self.orientation = v.orientation;
    }

    /// Load settings; a missing or unreadable file gives the defaults.
    /// The result is always sanitized.
    pub fn load(path: &Path) -> Settings {
        let parsed = fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str::<Settings>(&text).ok())
            .unwrap_or_default();
        parsed.sanitized()
    }

    /// Save atomically: write `settings.toml.tmp`, then rename over the target.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)
    }

    pub fn sanitized(mut self) -> Settings {
        for v in self.views.slots().into_iter().flatten() {
            v.orientation = v.orientation.sanitized();
        }
        Settings {
            orientation: self.orientation.sanitized(),
            tone: self.tone.sanitized(),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::{Orientation, Rotation};
    use std::fs;

    #[test]
    fn load_missing_is_default() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            Settings::load(&tmp.path().join("nope.toml")),
            Settings::default()
        );
    }

    #[test]
    fn load_garbage_is_default() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("settings.toml");
        fs::write(&p, "%%%not toml").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
    }

    #[test]
    fn load_bad_values_sanitized() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("settings.toml");
        fs::write(&p, "[orientation]\nzoom = 0.0\npan_x = 9.0\n").unwrap();
        let s = Settings::load(&p);
        assert_eq!((s.orientation.zoom, s.orientation.pan_x), (1.0, 1.0));
    }

    #[test]
    fn load_unknown_rotation_default() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("settings.toml");
        fs::write(
            &p,
            "preview_mirror = true\n[orientation]\nrotation = 45\nflip_h = true\n",
        )
        .unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.orientation.rotation, Rotation::R0);
        assert!(
            s.orientation.flip_h,
            "other fields must survive a bad rotation"
        );
        assert!(s.preview_mirror);
    }

    #[test]
    fn save_then_load_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("sub").join("settings.toml");
        let original = Settings {
            orientation: Orientation {
                flip_v: true,
                rotation: Rotation::R270,
                zoom: 2.5,
                pan_x: -0.5,
                ..Orientation::default()
            },
            preview_mirror: true,
            camera_id: Some("cam-b".into()),
            start_with_windows: true,
            follow_face: true,
            shot: Shot::Close,
            tone: Tone {
                brightness: 0.25,
                contrast: -0.5,
            },
            clean_up: false,
            auto_light: false,
            show_panel: false,
            quit_after_minutes: 30,
            views: Views {
                two: Some(SavedView {
                    shot: Shot::Wide,
                    ..SavedView::default()
                }),
                ..Views::default()
            },
        };
        original.save(&p).unwrap();
        assert_eq!(Settings::load(&p), original);
    }

    fn load_text(text: &str) -> Settings {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("settings.toml");
        fs::write(&p, text).unwrap();
        Settings::load(&p)
    }

    #[test]
    fn a_file_from_the_first_version_still_loads() {
        let s = load_text("preview_mirror = true\n[orientation]\nzoom = 2.0\nrotation = 90\n");
        assert_eq!((s.orientation.zoom, s.preview_mirror), (2.0, true));
        assert!(!s.follow_face, "following is off until asked for");
        assert!(s.clean_up && s.auto_light, "the better picture is on");
        assert!(s.show_panel, "the settings show");
        assert_eq!(
            s.quit_after_minutes, 0,
            "it stays open until told otherwise"
        );
        assert_eq!(s.views, Views::default());
    }

    #[test]
    fn an_unknown_shot_keeps_the_other_settings() {
        for shot in ["\"sideways\"", "7"] {
            let s = load_text(&format!("follow_face = true\nshot = {shot}\n"));
            assert_eq!((s.follow_face, s.shot), (true, Shot::Medium));
        }
    }

    #[test]
    fn saved_views_are_sanitized_too() {
        let mut s = load_text("[views.three.orientation]\nzoom = 99.0\n[tone]\ncontrast = 5.0\n");
        assert_eq!(s.views.slots()[2].unwrap().orientation.zoom, 8.0);
        assert_eq!(s.tone.contrast, 1.0);
    }

    #[test]
    fn a_saved_view_brings_the_framing_back() {
        let mut s = Settings {
            follow_face: true,
            shot: Shot::Close,
            ..Settings::default()
        };
        s.orientation.flip_h = true;
        let saved = s.saved_view();
        s.use_view(SavedView::default());
        assert!(!s.follow_face && !s.orientation.flip_h);
        s.use_view(saved);
        assert_eq!(s.saved_view(), saved);
    }
}
