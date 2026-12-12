//! Platform-independent FerroCam logic: frames, orientation pipeline,
//! settings, shared-memory protocol and pixel conversion.

/// COM class id of the FerroCam virtual camera media source.
pub const VCAM_CLSID_STR: &str = "{8D32DAE0-2D41-434D-A543-69DBA794FFFF}";
/// Friendly name; Windows appends "Windows Virtual Camera".
pub const VCAM_FRIENDLY_NAME: &str = "FerroCam";

pub mod camera_pick;
pub mod frame;
pub mod pixel;
pub mod settings;
pub mod shm;
pub mod transform;

pub use camera_pick::{CameraInfo, is_virtual, pick_default_camera};
pub use frame::{Frame, mirror_h};
pub use settings::Settings;
pub use transform::{Orientation, Rotation, render};
