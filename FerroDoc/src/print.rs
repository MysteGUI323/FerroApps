//! Printing through the Windows print dialog. Letters are sent to the printer as shapes, so the
//! paper shows exactly the lines and pages on screen.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, GlobalFree, HGLOBAL, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::UI::Controls::Dialogs::*;
use windows::core::{HSTRING, PCWSTR};

use crate::draw::{self, Canvas, EMBOLDEN, SLANT};
use crate::fonts::{Fonts, Pen};
use crate::layout::{DrawGlyph, Layout};
use crate::model::{Doc, Rgb};

/// Ask for a printer and print. `Ok(false)` means the user cancelled.
pub fn print(hwnd: isize, doc: &Doc, layout: &Layout, fonts: &Fonts, title: &str) -> Result<bool, String> {
    let pages = layout.pages.len().min(u16::MAX as usize) as u16;
    let mut d = PRINTDLGW {
        lStructSize: size_of::<PRINTDLGW>() as u32,
        hwndOwner: HWND(hwnd as *mut c_void),
        Flags: PD_RETURNDC | PD_NOSELECTION | PD_USEDEVMODECOPIESANDCOLLATE,
        nFromPage: 1,
        nToPage: pages,
        nMinPage: 1,
        nMaxPage: pages,
        nCopies: 1,
        ..Default::default()
    };
    // SAFETY: the structure is filled in as documented; handles it returns are freed below.
    unsafe {
        if !PrintDlgW(&mut d).as_bool() {
            let code = CommDlgExtendedError();
            return if code.0 == 0 { Ok(false) } else { Err("Windows could not open the print dialog. Is a printer installed?".into()) };
        }
        if !d.hDevMode.is_invalid() {
            let mode = GlobalLock(d.hDevMode) as *mut DEVMODEW;
            if !mode.is_null() {
                orient(d.hDC, &mut *mode, doc);
                _ = GlobalUnlock(d.hDevMode);
            }
        }
        let range = if d.Flags.contains(PD_PAGENUMS) { (d.nFromPage as usize, d.nToPage as usize) } else { (1, pages as usize) };
        let result = run(d.hDC, doc, layout, fonts, title, range, None);
        _ = DeleteDC(d.hDC);
        for h in [d.hDevMode, d.hDevNames] {
            if h != HGLOBAL::default() {
                _ = GlobalFree(Some(h));
            }
        }
        result.map(|()| true)
    }
}

/// Turn the paper to match the document.
unsafe fn orient(dc: HDC, mode: &mut DEVMODEW, doc: &Doc) {
    let turned = if doc.page.w > doc.page.h { DMORIENT_LANDSCAPE } else { DMORIENT_PORTRAIT };
    mode.dmFields |= DM_ORIENTATION;
    unsafe {
        mode.Anonymous1.Anonymous1.dmOrientation = turned as i16;
        ResetDCW(dc, mode);
    }
}

fn run(dc: HDC, doc: &Doc, layout: &Layout, fonts: &Fonts, title: &str, range: (usize, usize), file: Option<&str>) -> Result<(), String> {
    let title = HSTRING::from(title);
    let file = file.map(HSTRING::from);
    let info = DOCINFOW {
        cbSize: size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(title.as_ptr()),
        lpszOutput: file.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
        ..Default::default()
    };
    // SAFETY: `dc` is a valid printer context for the whole call and the strings outlive it.
    unsafe {
        let cap = |i| GetDeviceCaps(Some(dc), i) as f32;
        let (dx, dy) = (cap(LOGPIXELSX) / 72.0, cap(LOGPIXELSY) / 72.0);
        if dx <= 0.0 || dy <= 0.0 {
            return Err("The printer did not answer.".into());
        }
        // Paper smaller than the page: shrink rather than cut off.
        let (pw, ph) = (cap(PHYSICALWIDTH) / dx, cap(PHYSICALHEIGHT) / dy);
        let fit = if pw > 0.0 && ph > 0.0 { (pw / doc.page.w).min(ph / doc.page.h) } else { 1.0 };
        let fit = if fit < 0.98 { fit } else { 1.0 };
        let mut c = Printer {
            dc,
            fonts,
            doc,
            sx: dx * fit,
            sy: dy * fit,
            ox: -cap(PHYSICALOFFSETX),
            oy: -cap(PHYSICALOFFSETY),
            images: HashMap::new(),
        };
        if StartDocW(dc, &info) <= 0 {
            return Err("The document could not be sent to the printer.".into());
        }
        for p in layout.pages.iter().take(range.1).skip(range.0.saturating_sub(1)) {
            if StartPage(dc) <= 0 {
                AbortDoc(dc);
                return Err("The printer stopped responding.".into());
            }
            SetPolyFillMode(dc, WINDING);
            SetStretchBltMode(dc, HALFTONE);
            draw::page(p, &mut c);
            if EndPage(dc) <= 0 {
                AbortDoc(dc);
                return Err("The printer stopped responding.".into());
            }
        }
        if EndDoc(dc) <= 0 {
            return Err("The document could not be printed.".into());
        }
    }
    Ok(())
}

struct Bitmap {
    w: i32,
    h: i32,
    bgra: Vec<u8>,
}

struct Printer<'a> {
    dc: HDC,
    fonts: &'a Fonts,
    doc: &'a Doc,
    sx: f32,
    sy: f32,
    ox: f32,
    oy: f32,
    images: HashMap<u32, Option<Bitmap>>,
}

impl Printer<'_> {
    fn at(&self, x: f32, y: f32) -> POINT {
        POINT { x: (x * self.sx + self.ox).round() as i32, y: (y * self.sy + self.oy).round() as i32 }
    }

    /// Fill whatever `f` adds to the current path.
    fn with_brush(&self, color: Rgb, f: impl FnOnce()) {
        // SAFETY: the brush is deselected before it is deleted.
        unsafe {
            let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([color[0], color[1], color[2], 0])));
            let old = SelectObject(self.dc, brush.into());
            f();
            SelectObject(self.dc, old);
            _ = DeleteObject(brush.into());
        }
    }
}

impl Canvas for Printer<'_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgb) {
        let (a, b) = (self.at(x, y), self.at(x + w, y + h));
        // Thin lines must not round away to nothing.
        let r = RECT { left: a.x, top: a.y, right: b.x.max(a.x + 1), bottom: b.y.max(a.y + 1) };
        // SAFETY: plain GDI call on a valid context; the brush is ours.
        unsafe {
            let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([color[0], color[1], color[2], 0])));
            FillRect(self.dc, &r, brush);
            _ = DeleteObject(brush.into());
        }
    }

    fn glyphs(&mut self, x: f32, y: f32, glyphs: &[DrawGlyph]) {
        for run in draw::runs(glyphs) {
            self.with_brush(run[0].color, || {
                for g in run.iter().filter(|g| !g.c.is_whitespace()) {
                    let copies = if g.fake_bold { 2 } else { 1 };
                    for k in 0..copies {
                        let shift = k as f32 * g.size * EMBOLDEN;
                        let mut pen = PathPen { p: self, x: x + g.x + shift, y: y + g.dy, size: g.size, slant: if g.fake_italic { SLANT } else { 0.0 }, at: (0.0, 0.0) };
                        // SAFETY: a path is opened, filled and closed on a valid context.
                        unsafe {
                            _ = BeginPath(self.dc);
                            self.fonts.outline(g.face, g.gid, &mut pen);
                            _ = EndPath(self.dc);
                            _ = FillPath(self.dc);
                        }
                    }
                }
            });
        }
    }

    fn image(&mut self, id: u32, x: f32, y: f32, w: f32, h: f32) {
        let doc = self.doc;
        let img = self.images.entry(id).or_insert_with(|| {
            let i = doc.images.get(&id)?.decode()?;
            let (w, h) = (i.width() as i32, i.height() as i32);
            // Printers have no transparency: blend with white paper.
            let blend = |c: u8, a: u8| (255 - a as u32 + c as u32 * a as u32 / 255).min(255) as u8;
            let bgra = i.pixels().flat_map(|p| [blend(p[2], p[3]), blend(p[1], p[3]), blend(p[0], p[3]), 0]).collect();
            Some(Bitmap { w, h, bgra })
        });
        let Some(img) = img else { return };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: img.w,
                biHeight: -img.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let bits = img.bgra.as_ptr().cast::<c_void>();
        let (iw, ih) = (img.w, img.h);
        let (a, b) = (self.at(x, y), self.at(x + w, y + h));
        // SAFETY: `bits` holds iw * ih * 4 bytes, as the header says.
        unsafe {
            StretchDIBits(self.dc, a.x, a.y, b.x - a.x, b.y - a.y, 0, 0, iw, ih, Some(bits), &info, DIB_RGB_COLORS, SRCCOPY);
        }
    }
}

struct PathPen<'a, 'b> {
    p: &'a Printer<'b>,
    x: f32,
    y: f32,
    size: f32,
    slant: f32,
    at: (f32, f32),
}

impl PathPen<'_, '_> {
    fn map(&self, (x, y): (f32, f32)) -> POINT {
        self.p.at(self.x + (x - y * self.slant) * self.size, self.y + y * self.size)
    }
}

impl Pen for PathPen<'_, '_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = (x, y);
        let p = self.map((x, y));
        // SAFETY: GDI path calls on a valid context, here and below.
        unsafe { _ = MoveToEx(self.p.dc, p.x, p.y, None) };
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.at = (x, y);
        let p = self.map((x, y));
        unsafe { _ = LineTo(self.p.dc, p.x, p.y) };
    }

    fn quad_to(&mut self, a: (f32, f32), b: (f32, f32)) {
        let s = self.at;
        let mix = |p: (f32, f32)| (p.0 + (a.0 - p.0) * 2.0 / 3.0, p.1 + (a.1 - p.1) * 2.0 / 3.0);
        self.cubic_to(mix(s), mix(b), b);
    }

    fn cubic_to(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32)) {
        self.at = c;
        unsafe { _ = PolyBezierTo(self.p.dc, &[self.map(a), self.map(b), self.map(c)]) };
    }

    fn close(&mut self) {
        unsafe { _ = CloseFigure(self.p.dc) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints to a file: `FERRODOC_OUT=<folder> cargo test -- --ignored prints`.
    #[test]
    #[ignore = "needs the Microsoft Print to PDF printer"]
    fn prints_through_windows() {
        let doc = crate::docx::full_example();
        let mut fonts = Fonts::load();
        let l = crate::layout::layout(&doc, &mut fonts, &mut Default::default());
        let out = std::path::PathBuf::from(std::env::var_os("FERRODOC_OUT").unwrap()).join("printed.pdf");
        unsafe {
            let name = HSTRING::from("Microsoft Print to PDF");
            let dc = CreateDCW(PCWSTR::null(), PCWSTR(name.as_ptr()), PCWSTR::null(), None);
            assert!(!dc.is_invalid());
            run(dc, &doc, &l, &fonts, "Test", (1, 99), Some(out.to_str().unwrap())).unwrap();
            _ = DeleteDC(dc);
        }
    }
}
