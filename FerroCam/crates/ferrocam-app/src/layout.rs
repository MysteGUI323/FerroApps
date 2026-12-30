//! Where things go in the window, for any window size.

use eframe::egui::{Rect, Vec2, pos2, vec2};

/// The settings panel's width.
pub const PANEL: f32 = 272.0;
/// The height of the bar with the photo and record buttons.
pub const BAR: f32 = 76.0;
/// Space around the picture.
pub const MARGIN: f32 = 14.0;
/// Narrower windows show the panel over the picture instead of beside it.
const ROOMY: f32 = 720.0;
/// The smallest window that still fits the buttons.
pub const SMALLEST: [f32; 2] = [420.0, 320.0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The space the picture may fill.
    pub picture: Rect,
    pub bar: Rect,
    pub panel: Option<Rect>,
}

/// Whether the panel would cover the picture in a window this wide.
pub fn panel_floats(width: f32) -> bool {
    width < ROOMY
}

pub fn layout(window: Rect, panel: bool) -> Layout {
    let floats = panel_floats(window.width());
    let bar_top = (window.bottom() - BAR).max(window.top());
    let panel = panel.then(|| {
        let left = (window.right() - PANEL).max(window.left());
        // Over the picture, it leaves the bar and its hide button in reach.
        let bottom = if floats { bar_top } else { window.bottom() };
        Rect::from_min_max(pos2(left, window.top()), pos2(window.right(), bottom))
    });
    let right = match panel {
        Some(p) if !floats => p.left(),
        _ => window.right(),
    };
    let picture = Rect::from_min_max(
        window.min + Vec2::splat(MARGIN),
        pos2(right - MARGIN, bar_top),
    );
    Layout {
        picture: Rect::from_min_max(picture.min, picture.max.max(picture.min)),
        bar: Rect::from_min_max(
            pos2(window.left() + MARGIN, bar_top),
            pos2(right - MARGIN, window.bottom()),
        ),
        panel,
    }
}

/// The largest rectangle shaped like `size` that fits in `space`, centred,
/// and its scale in points per pixel.
pub fn fit(space: Rect, size: Vec2) -> (Rect, f32) {
    let scale = (space.width() / size.x)
        .min(space.height() / size.y)
        .max(0.01);
    let shown = vec2(size.x * scale, size.y * scale);
    (Rect::from_center_size(space.center(), shown), scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Pos2;

    const PICTURES: [Vec2; 3] = [vec2(1280.0, 720.0), vec2(640.0, 480.0), vec2(720.0, 1280.0)];

    fn windows() -> impl Iterator<Item = Rect> {
        let sizes = [SMALLEST, [719.0, 500.0], [720.0, 320.0], [1120.0, 640.0]];
        let more = [[1920.0, 1040.0], [3440.0, 1400.0], [500.0, 1400.0]];
        sizes
            .into_iter()
            .chain(more)
            .map(|s| Rect::from_min_size(Pos2::ZERO, s.into()))
    }

    #[test]
    fn the_whole_picture_fits_at_every_size() {
        for window in windows() {
            for panel in [false, true] {
                let l = layout(window, panel);
                for size in PICTURES {
                    let (shown, _) = fit(l.picture, size);
                    let what = format!("{size} in {window}, panel {panel}: {shown}");
                    assert!(l.picture.expand(0.1).contains_rect(shown), "{what}");
                    let shape = shown.width() / shown.height();
                    assert!((shape - size.x / size.y).abs() < 0.01, "{what}");
                    assert!(shown.height() > 100.0, "too small: {what}");
                }
            }
        }
    }

    #[test]
    fn the_panel_never_covers_the_bar() {
        for window in windows() {
            let l = layout(window, true);
            assert!(l.picture.bottom() <= l.bar.top());
            let panel = l.panel.unwrap();
            assert!(window.contains_rect(panel));
            assert!(!panel.shrink(0.1).intersects(l.bar), "in {window}");
            if !panel_floats(window.width()) {
                assert!(l.picture.right() <= panel.left());
            }
        }
    }

    #[test]
    fn hiding_the_panel_gives_its_space_to_the_picture() {
        let window = Rect::from_min_size(Pos2::ZERO, vec2(1120.0, 640.0));
        let (with, without) = (layout(window, true), layout(window, false));
        assert_eq!(without.picture.width() - with.picture.width(), PANEL);
        assert_eq!(without.panel, None);
    }

    #[test]
    fn a_tiny_window_has_no_negative_sizes() {
        let l = layout(Rect::from_min_size(Pos2::ZERO, vec2(20.0, 20.0)), true);
        assert!(l.picture.width() >= 0.0 && l.picture.height() >= 0.0);
        assert!(fit(l.picture, vec2(1280.0, 720.0)).1 > 0.0);
    }
}
