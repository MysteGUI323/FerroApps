//! Platform-independent FerroCam logic: frames, orientation pipeline,
//! settings, shared-memory protocol and pixel conversion.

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
