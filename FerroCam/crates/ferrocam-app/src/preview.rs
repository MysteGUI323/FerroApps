//! The live picture as a texture. Frames go to the graphics chip as they are
//! (BGRA), with no conversion and no copy in between.

use std::sync::Arc;

use eframe::egui::TextureId;
use eframe::glow::{self, HasContext, PixelUnpackData};
use ferrocam_core::Frame;

pub struct Preview {
    gl: Arc<glow::Context>,
    texture: glow::Texture,
    id: TextureId,
    size: (u32, u32),
}

impl Preview {
    /// None if the graphics driver can't make a texture.
    pub fn new(window: &mut eframe::Frame) -> Option<Preview> {
        let gl = window.gl()?.clone();
        // SAFETY: called from ui(), where the window's OpenGL context is current.
        let texture = unsafe {
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (what, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, what, value as i32);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            texture
        };
        Some(Preview {
            id: window.register_native_glow_texture(texture),
            gl,
            texture,
            size: (0, 0),
        })
    }

    /// Show `f`. Call from ui().
    pub fn show(&mut self, f: &Frame) {
        if f.width == 0 || f.height == 0 || f.data.len() < f.width as usize * f.height as usize * 4
        {
            return;
        }
        let (w, h) = (f.width as i32, f.height as i32);
        let (target, bgra, bytes) = (glow::TEXTURE_2D, glow::BGRA, glow::UNSIGNED_BYTE);
        let pixels = PixelUnpackData::Slice(Some(&f.data));
        // SAFETY: the context is current in ui(), and `data` holds the whole
        // picture, checked above.
        unsafe {
            self.gl.bind_texture(target, Some(self.texture));
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            if self.size == (f.width, f.height) {
                self.gl
                    .tex_sub_image_2d(target, 0, 0, 0, w, h, bgra, bytes, pixels);
            } else {
                let kind = glow::RGBA8 as i32;
                self.gl
                    .tex_image_2d(target, 0, kind, w, h, 0, bgra, bytes, pixels);
                self.size = (f.width, f.height);
            }
            self.gl.bind_texture(target, None);
        }
    }

    pub fn id(&self) -> TextureId {
        self.id
    }

    /// The picture's size in pixels; zero before the first one.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}
