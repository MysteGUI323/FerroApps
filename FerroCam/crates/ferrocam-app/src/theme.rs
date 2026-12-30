//! FerroCam's colours and type.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, vec2};

/// The orange of every Ferro app's icon.
pub const ORANGE: Color32 = Color32::from_rgb(0xE8, 0x78, 0x28);
/// Text and symbols on orange.
pub const ON_ORANGE: Color32 = Color32::from_rgb(0x1C, 0x0D, 0x02);
pub const RECORD: Color32 = Color32::from_rgb(0xD8, 0x32, 0x2A);
pub const WINDOW: Color32 = Color32::from_rgb(0x17, 0x17, 0x1A);
pub const PANEL: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x22);
pub const CONTROL: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x33);
pub const HOVER: Color32 = Color32::from_rgb(0x3A, 0x3A, 0x42);
pub const LINE: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x33);
pub const TEXT: Color32 = Color32::from_rgb(0xEC, 0xEC, 0xEE);
pub const QUIET: Color32 = Color32::from_rgb(0xA6, 0xA6, 0xAE);
/// Around whatever the keyboard is on.
pub const FOCUS: Color32 = Color32::from_rgb(0xF6, 0xB4, 0x80);

pub fn apply(ctx: &egui::Context) {
    use_windows_font(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
    ctx.all_styles_mut(|style| {
        let size = |s| FontId::new(s, FontFamily::Proportional);
        style.text_styles.insert(TextStyle::Body, size(13.5));
        style.text_styles.insert(TextStyle::Button, size(13.5));
        style.text_styles.insert(TextStyle::Small, size(12.0));
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.icon_width = 16.0;

        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = WINDOW;
        v.window_fill = CONTROL;
        v.window_stroke = Stroke::new(1.0, HOVER);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = WINDOW;
        v.selection.bg_fill = ORANGE;
        v.selection.stroke = Stroke::new(1.0, ON_ORANGE);
        v.slider_trailing_fill = false;
        let w = &mut v.widgets;
        for (state, fill, text) in [
            (&mut w.noninteractive, PANEL, TEXT),
            (&mut w.inactive, CONTROL, TEXT),
            (&mut w.hovered, HOVER, TEXT),
            (&mut w.active, HOVER, TEXT),
            (&mut w.open, HOVER, TEXT),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, text);
            state.corner_radius = CornerRadius::same(7);
            state.expansion = 0.0;
        }
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.active.bg_stroke = Stroke::new(1.5, FOCUS);
    });
}

/// Windows' own typeface, with egui's as the fallback.
fn use_windows_font(ctx: &egui::Context) {
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let file = std::path::Path::new(&windows).join("Fonts\\segoeui.ttf");
    let Ok(data) = std::fs::read(file) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("segoe".into(), Arc::new(egui::FontData::from_owned(data)));
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "segoe".into());
    ctx.set_fonts(fonts);
}
