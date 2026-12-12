//! Platform-independent FerroCam logic: frames, orientation pipeline,
//! settings, shared-memory protocol and pixel conversion.

pub mod frame;
pub mod transform;

pub use frame::{Frame, mirror_h};
pub use transform::{Orientation, Rotation, render};
