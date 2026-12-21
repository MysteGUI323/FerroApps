# Ferro icons

One look for every Ferro app, taken from FerroKey: a flat orange tile with a single white object on it.

![All icons](preview.png)

## The style

All measurements are on a 128 × 128 grid.

- **Tile:** full size, corner radius 28, solid `#E87828`.
- **Symbol:** one solid `#FFFFFF` object that says what the app does (key, page, calculator, webcam). Centred, at most about 90 units on its longest side.
- **Thickness:** 12 units, like FerroKey's key. Nothing thinner than 8, except the gap between the key's teeth.
- **Detail:** cut out of the white so the orange shows through. No other colours, gradients, shadows or outlines.
- **Small version:** `<app>-small.svg` is used at 16 and 20 px. It's simpler, and its edges sit on multiples of 8 so they stay sharp at 16 px.

## Changing an icon

Edit the SVG in `svg/`, then run this from the `Icons` folder:

```
cargo run --release -- preview
cargo run --release
```

The first only redraws `preview.png`. The second also writes the icons into each app's folder. Rebuild the app afterwards.

The Android launcher icon is a separate copy of the key: `Ferrokey/android/app/src/main/res/drawable/ic_launcher_fg.xml`.

## Adding an app

1. Draw `svg/<app>.svg` and `svg/<app>-small.svg`.
2. Add the app to the lists at the top of `src/main.rs`.
3. Copy `build.rs` and the `winresource` build dependency from FerroCalc.

`previous/` holds the icons and source files from before this style, as they were on 2026-12-16.
