//! Choosing which physical webcam to open (never FerroCam itself).

/// A camera as Windows lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    pub id: String,
    pub name: String,
}

/// True for FerroCam and any other Windows virtual camera.
pub fn is_virtual(c: &CameraInfo) -> bool {
    let name = c.name.to_lowercase();
    name.contains("ferrocam") || name.contains("windows virtual camera")
}

/// The saved camera if it is present and physical, else the first physical one.
pub fn pick_default_camera(cams: &[CameraInfo], saved_id: Option<&str>) -> Option<usize> {
    if let Some(id) = saved_id {
        if let Some(i) = cams.iter().position(|c| c.id == id && !is_virtual(c)) {
            return Some(i);
        }
    }
    cams.iter().position(|c| !is_virtual(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(id: &str, name: &str) -> CameraInfo {
        CameraInfo {
            id: id.into(),
            name: name.into(),
        }
    }

    fn cams() -> Vec<CameraInfo> {
        vec![
            cam("vcam", "FerroCam Windows Virtual Camera"),
            cam("cam-a", "ACER HD User Facing"),
            cam("cam-b", "USB Webcam"),
        ]
    }

    #[test]
    fn skips_virtual_cameras() {
        let c = vec![
            cam("vcam", "FerroCam Windows Virtual Camera"),
            cam("cam-a", "HD User Facing"),
        ];
        assert_eq!(pick_default_camera(&c, None), Some(1));
    }

    #[test]
    fn skips_other_virtual_cameras_case_insensitive() {
        let c = vec![
            cam("x", "obs (windows virtual camera)"),
            cam("cam-a", "HD User Facing"),
        ];
        assert_eq!(pick_default_camera(&c, None), Some(1));
    }

    #[test]
    fn prefers_saved_id() {
        assert_eq!(pick_default_camera(&cams(), Some("cam-b")), Some(2));
    }

    #[test]
    fn ignores_saved_virtual_id() {
        assert_eq!(pick_default_camera(&cams(), Some("vcam")), Some(1));
    }

    #[test]
    fn missing_saved_id_falls_back() {
        assert_eq!(pick_default_camera(&cams(), Some("gone")), Some(1));
    }

    #[test]
    fn only_virtual_gives_none() {
        let c = vec![cam("vcam", "FerroCam Windows Virtual Camera")];
        assert_eq!(pick_default_camera(&c, None), None);
    }
}
