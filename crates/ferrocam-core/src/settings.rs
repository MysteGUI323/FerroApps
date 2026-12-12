//! Persistent user settings (`%APPDATA%\FerroCam\settings.toml`).

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::transform::Orientation;

/// Everything FerroCam remembers between sessions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub orientation: Orientation,
    pub preview_mirror: bool,
    pub camera_id: Option<String>,
    pub start_with_windows: bool,
}

impl Settings {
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

    pub fn sanitized(self) -> Settings {
        Settings {
            orientation: self.orientation.sanitized(),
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
        };
        original.save(&p).unwrap();
        assert_eq!(Settings::load(&p), original);
    }
}
