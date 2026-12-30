//! Platform-independent FerroCam logic: frames, orientation pipeline,
//! settings, shared-memory protocol and pixel conversion.

/// COM class id of the FerroCam virtual camera media source.
pub const VCAM_CLSID_STR: &str = "{8D32DAE0-2D41-434D-A543-69DBA794FFFF}";
/// Friendly name; Windows appends "Windows Virtual Camera".
pub const VCAM_FRIENDLY_NAME: &str = "FerroCam";

pub mod camera_pick;
pub mod clean;
pub mod frame;
pub mod framing;
pub mod light;
pub mod pixel;
pub mod settings;
pub mod shm;
pub mod tone;
pub mod transform;
mod wide;

pub use camera_pick::{CameraInfo, is_virtual, pick_default_camera};
pub use clean::Cleaner;
pub use frame::{Frame, mirror_h};
pub use framing::{Aim, FaceBox, Framer, Look, Shot};
pub use light::AutoLight;
pub use settings::{SavedView, Settings};
pub use tone::Tone;
pub use transform::{Orientation, Rotation, render};
