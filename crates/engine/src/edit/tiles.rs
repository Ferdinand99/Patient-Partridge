//! Parts of a page drawn at full resolution, tile by tile: the x-ray of a redaction (what is still
//! drawn inside a region once everything the region meets is gone), the check that a region shows
//! its fill colour, and whether a copy of a text a page holds can be seen at all.
//!
//! A part is drawn at [`SCALE`] pixels a point whatever the size of the page (a giant page is not
//! drawn smaller, so thin ink stays at least a pixel wide), in tiles of at most [`TILE`] pixels a
//! side, each drawn as a window of the whole page drawn at that scale (`FPDF_RenderPageBitmap` with
//! the page placed at a negative start). The boxes of the parts are placed with the same mapping
//! (`FPDF_PageToDevice` at the size of the whole page), so a box and its pixels agree. Only the
//! content of the page is drawn, on white: no annotations and no form fields.
//!
//! PDFium leaves out of a drawing every object whose bounds lie outside it, wherever the object
//! paints. An object whose bounds lie (the very thing the x-ray looks for) is drawn in a tile only
//! when its bounds meet that tile. So [`unlike`] draws the whole page in one drawing as well: at
//! full resolution when the page has at most [`WHOLE_PIXELS`] pixels at [`SCALE`] (every page up to
//! about 2,000 points a side), and smaller for a giant page, whose regions are then also drawn in
//! tiles at full resolution.
//!
//! A part is never passed for having nothing to look at: when a box has fewer than [`MIN_SIDE`]
//! pixels across or up (after its edge is left out) in those drawings, it is drawn again finer
//! ([`fine`]): the whole page once more, in one drawing, at twice, four times ... the scale along
//! the axis (or axes) where the box is too thin, up to [`FINE_MAX`] pixels a point, so that an
//! object whose bounds lie elsewhere on the page is still drawn; on a giant page, the box alone in
//! tiles at that finer scale. A box that has too few pixels even then, or whose finer drawing of
//! the whole page would have more than [`WHOLE_PIXELS`], cannot be checked (the caller fails
//! closed).
//!
//! [`neutralise`] makes every object of a page draw what it draws as opaque black ink, in memory:
//! the x-ray counts ink a reader would not see (white, transparent, blended away, overprinted,
//! invisible text) as ink.

use std::os::raw::{c_int, c_ulong};

use pdfium_render::prelude::*;

/// Pixels a point of the drawings of the parts of a page.
pub(crate) const SCALE: f32 = 2.0;
/// The longest side of a tile, in pixels.
const TILE: i32 = 2048;
/// The most pixels of one part that are drawn; a bigger part cannot be drawn (the caller fails
/// closed).
pub(crate) const MAX_PIXELS: i64 = 1 << 30;
/// The most pixels of a drawing of a whole page in one bitmap.
pub(crate) const WHOLE_PIXELS: i64 = 16_000_000;
/// The fewest pixels a box that is checked has across and up, after its edge is left out: so at
/// least 16 pixels a box. Ink one pixel wide that crosses the box, in any direction, then meets at
/// least four of its pixels; the edge left out (for the blend of a neighbour's outline) never takes
/// all of the box; and a box this size at two pixels a point (2 points) is what the verifier, at
/// the same resolution, still checks after its own edge.
pub(crate) const MIN_SIDE: i32 = 4;
/// The finest drawing of a box that is too small at [`SCALE`], in pixels a point (a box less than
/// a tenth of a point across, after the edge, has too few pixels even then).
pub(crate) const FINE_MAX: f32 = 64.0;
/// How deep form objects are followed by [`neutralise`].
const MAX_FORM_DEPTH: usize = 16;

// `FPDF_PAGEOBJ_*`.
const OBJ_TEXT: c_int = 1;
const OBJ_FORM: c_int = 5;

/// The whole page drawn at a scale: its size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Canvas {
    pub w: i32,
    pub h: i32,
}

/// The page drawn whole at `scale` pixels a point; `None` when it has no usable size or would be
/// too big to place in pixels.
pub(crate) fn canvas(b: &dyn PdfiumLibraryBindings, page: FPDF_PAGE, scale: f32) -> Option<Canvas> {
    canvas_xy(b, page, scale, scale)
}

/// The page drawn whole at `sx` pixels a point across and `sy` up (as the page is drawn, turned by
/// its `/Rotate`); `None` when it has no usable size or would be too big to place in pixels.
pub(crate) fn canvas_xy(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    sx: f32,
    sy: f32,
) -> Option<Canvas> {
    // SAFETY: the page is open.
    let width = unsafe { b.FPDF_GetPageWidthF(page) };
    let height = unsafe { b.FPDF_GetPageHeightF(page) };
    let fine = |v: f32| v.is_finite() && v >= 1.0;
    let scale = |v: f32| v.is_finite() && v > 0.0;
    if !(fine(width) && fine(height) && scale(sx) && scale(sy)) {
        return None;
    }
    let (w, h) = ((width * sx).round(), (height * sy).round());
    // Room for a start that is far off the page, and for the sums of a tile.
    let limit = (i32::MAX / 4) as f32;
    if !(w >= 1.0 && h >= 1.0 && w <= limit && h <= limit) {
        return None;
    }
    Some(Canvas {
        w: w as i32,
        h: h as i32,
    })
}

/// The pixels of a box `[x0, y0, x1, y1]` of the page's user space on the canvas: `[left, top,
/// right, bottom)`, less `edge` pixels at each side, kept on the canvas (it may be empty). `None`
/// when PDFium cannot place a corner.
pub(crate) fn device_box(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    c: &Canvas,
    r: [f32; 4],
    edge: i32,
) -> Option<[i32; 4]> {
    let mut xs = [0 as c_int; 4];
    let mut ys = [0 as c_int; 4];
    for (k, (x, y)) in [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])]
        .into_iter()
        .enumerate()
    {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        // SAFETY: the page is open; the outputs are written by the call.
        let ok = unsafe {
            b.FPDF_PageToDevice(
                page,
                0,
                0,
                c.w,
                c.h,
                0,
                f64::from(x),
                f64::from(y),
                &mut xs[k],
                &mut ys[k],
            )
        };
        if !b.is_true(ok) {
            return None;
        }
    }
    let lo = |v: &[c_int; 4]| v.iter().copied().min().unwrap_or(0);
    let hi = |v: &[c_int; 4]| v.iter().copied().max().unwrap_or(0);
    Some([
        lo(&xs).saturating_add(edge).clamp(0, c.w),
        lo(&ys).saturating_add(edge).clamp(0, c.h),
        hi(&xs).saturating_sub(edge).clamp(0, c.w),
        hi(&ys).saturating_sub(edge).clamp(0, c.h),
    ])
}

/// How many pixels a part `[left, top, right, bottom)` has (0 when it is empty).
pub(crate) fn pixels(area: [i32; 4]) -> i64 {
    let w = i64::from(area[2]) - i64::from(area[0]);
    let h = i64::from(area[3]) - i64::from(area[1]);
    if w <= 0 || h <= 0 {
        0
    } else {
        w * h
    }
}

/// One tile of a drawing: where it starts on the canvas, its size, and its pixels (BGRx rows of
/// `stride` bytes).
pub(crate) struct Tile<'a> {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    data: &'a [u8],
    stride: usize,
}

impl Tile<'_> {
    /// The colour (red, green, blue) of the pixel at `(x, y)` of the canvas, which must lie in the
    /// tile.
    pub fn rgb(&self, x: i32, y: i32) -> [u8; 3] {
        let at = (y - self.y) as usize * self.stride + (x - self.x) as usize * 4;
        [self.data[at + 2], self.data[at + 1], self.data[at]]
    }
}

/// Draws the part `area` of the page in one bitmap and hands it to `f`, which says whether to go
/// on. `None` when it could not be drawn.
fn draw_one(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    c: &Canvas,
    area: [i32; 4],
    f: &mut dyn FnMut(&Tile<'_>) -> bool,
) -> Option<bool> {
    let (x, y) = (area[0], area[1]);
    let (w, h) = (area[2] - area[0], area[3] - area[1]);
    // SAFETY (every call below): the page is open; the bitmap is destroyed before this returns,
    // and its buffer is read only while it lives.
    let bitmap = unsafe { b.FPDFBitmap_Create(w, h, 0) };
    if bitmap.is_null() {
        return None;
    }
    unsafe {
        b.FPDFBitmap_FillRect(bitmap, 0, 0, w, h, 0xFFFF_FFFF);
        b.FPDF_RenderPageBitmap(bitmap, page, -x, -y, c.w, c.h, 0, 0);
    }
    let stride = unsafe { b.FPDFBitmap_GetStride(bitmap) };
    let buffer = unsafe { b.FPDFBitmap_GetBuffer(bitmap) }.cast::<u8>();
    if buffer.is_null() || stride < w * 4 {
        unsafe { b.FPDFBitmap_Destroy(bitmap) };
        return None;
    }
    // SAFETY: the bitmap holds `stride * h` bytes until it is destroyed below.
    let data = unsafe { std::slice::from_raw_parts(buffer, stride as usize * h as usize) };
    let go_on = f(&Tile {
        x,
        y,
        w,
        h,
        data,
        stride: stride as usize,
    });
    unsafe { b.FPDFBitmap_Destroy(bitmap) };
    Some(go_on)
}

/// Draws the part `area` of the page tile by tile and hands each tile to `f`, which says whether
/// to go on. `false` when the part is too big ([`MAX_PIXELS`]) or a tile could not be drawn; an
/// empty part draws nothing and is `true`.
pub(crate) fn draw(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    c: &Canvas,
    area: [i32; 4],
    f: &mut dyn FnMut(&Tile<'_>) -> bool,
) -> bool {
    let total = pixels(area);
    if total == 0 {
        return true;
    }
    if total > MAX_PIXELS {
        return false;
    }
    let mut y = area[1];
    while y < area[3] {
        let h = TILE.min(area[3] - y);
        let mut x = area[0];
        while x < area[2] {
            let w = TILE.min(area[2] - x);
            match draw_one(b, page, c, [x, y, x + w, y + h], f) {
                None => return false,
                Some(false) => return true,
                Some(true) => {}
            }
            x += w;
        }
        y += h;
    }
    true
}

/// Whether a part has at least [`MIN_SIDE`] pixels across and up.
pub(crate) fn checkable(area: [i32; 4]) -> bool {
    area[2] - area[0] >= MIN_SIDE && area[3] - area[1] >= MIN_SIDE
}

/// For each box `(box, colour)` (in the page's user space), how many pixels inside it, less `edge`
/// pixels at each side, differ from its colour by more than `tolerance` in a channel; `None` for a
/// box that could not be placed or drawn, or that has too few pixels to check even at
/// [`FINE_MAX`]. The whole page is drawn in one drawing (see the module); on a page bigger than
/// [`WHOLE_PIXELS`] at [`SCALE`], and for a box with too few pixels in that drawing, the box is
/// drawn again in tiles at [`SCALE`] (or finer, see [`fine`]); the counts of both are added.
pub(crate) fn unlike(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    boxes: &[([f32; 4], [u8; 3])],
    edge: i32,
    tolerance: u8,
) -> Vec<Option<u64>> {
    let mut out: Vec<Option<u64>> = vec![Some(0); boxes.len()];
    let Some(full) = canvas(b, page, SCALE) else {
        return vec![None; boxes.len()];
    };
    let whole = i64::from(full.w) * i64::from(full.h);
    let giant = whole > WHOLE_PIXELS;
    let one = if giant {
        canvas(
            b,
            page,
            SCALE * (WHOLE_PIXELS as f32 / whole as f32).sqrt() * 0.99,
        )
    } else {
        Some(full)
    };
    let Some(one) = one.filter(|c| i64::from(c.w) * i64::from(c.h) <= WHOLE_PIXELS) else {
        return vec![None; boxes.len()];
    };
    let areas: Vec<Option<[i32; 4]>> = boxes
        .iter()
        .map(|(r, _)| device_box(b, page, &one, *r, edge))
        .collect();
    let mut counts = vec![0u64; boxes.len()];
    let drawn = draw_one(b, page, &one, [0, 0, one.w, one.h], &mut |t| {
        for (k, (area, (_, want))) in areas.iter().zip(boxes).enumerate() {
            let Some(a) = area else { continue };
            for y in a[1]..a[3] {
                for x in a[0]..a[2] {
                    let px = t.rgb(x, y);
                    if (0..3).any(|i| px[i].abs_diff(want[i]) > tolerance) {
                        counts[k] += 1;
                    }
                }
            }
        }
        true
    });
    if drawn.is_none() {
        return vec![None; boxes.len()];
    }
    for (k, area) in areas.iter().enumerate() {
        out[k] = area.map(|_| counts[k]);
    }
    for (k, (r, want)) in boxes.iter().enumerate() {
        let coarse = areas[k].is_some_and(checkable);
        if coarse && !giant {
            continue;
        }
        let more = if giant {
            // The drawing at full resolution, tile by tile (finer where the box is thin).
            fine_tiles(b, page, *r, edge)
                .and_then(|(c, a)| count_unlike(b, page, &c, a, *want, tolerance))
        } else {
            fine(b, page, *r, edge).and_then(|(c, a)| count_whole(b, page, &c, a, *want, tolerance))
        };
        out[k] = match (out[k], more) {
            (Some(x), Some(y)) => Some(x + y),
            _ => None,
        };
    }
    out
}

/// The coarsest drawing of the whole page at [`SCALE`] pixels a point, or twice, four times ...
/// that along an axis where it is needed (at most [`FINE_MAX`]), in which the box `r` (less `edge`
/// pixels at each side) is [`checkable`], with the box's part of it. `None` when there is none,
/// when that drawing would have more than [`WHOLE_PIXELS`], or when the box cannot be placed.
pub(crate) fn fine(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    r: [f32; 4],
    edge: i32,
) -> Option<(Canvas, [i32; 4])> {
    let (mut sx, mut sy) = (SCALE, SCALE);
    loop {
        let c = canvas_xy(b, page, sx, sy)?;
        let area = device_box(b, page, &c, r, edge)?;
        let across = area[2] - area[0] >= MIN_SIDE;
        let up = area[3] - area[1] >= MIN_SIDE;
        if across && up {
            return (i64::from(c.w) * i64::from(c.h) <= WHOLE_PIXELS).then_some((c, area));
        }
        if !across {
            sx *= 2.0;
        }
        if !up {
            sy *= 2.0;
        }
        if sx > FINE_MAX || sy > FINE_MAX {
            return None;
        }
    }
}

/// The coarsest drawing at [`SCALE`] pixels a point, or twice, four times ... that (at most
/// [`FINE_MAX`]), in which the box `r` (less `edge` pixels at each side) is [`checkable`], with
/// the box's part of it, to be drawn tile by tile. `None` when there is none, or the box cannot be
/// placed.
fn fine_tiles(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    r: [f32; 4],
    edge: i32,
) -> Option<(Canvas, [i32; 4])> {
    let mut scale = SCALE;
    while scale <= FINE_MAX {
        let c = canvas(b, page, scale)?;
        let area = device_box(b, page, &c, r, edge)?;
        if checkable(area) {
            return Some((c, area));
        }
        scale *= 2.0;
    }
    None
}

/// How many pixels of the part `area` differ from `want` by more than `tolerance` in a channel,
/// the whole page drawn in one drawing on the canvas `c`. `None` when it cannot be drawn.
fn count_whole(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    c: &Canvas,
    area: [i32; 4],
    want: [u8; 3],
    tolerance: u8,
) -> Option<u64> {
    let mut count = 0u64;
    draw_one(b, page, c, [0, 0, c.w, c.h], &mut |t| {
        for y in area[1]..area[3] {
            for x in area[0]..area[2] {
                let px = t.rgb(x, y);
                if (0..3).any(|i| px[i].abs_diff(want[i]) > tolerance) {
                    count += 1;
                }
            }
        }
        true
    })?;
    Some(count)
}

/// How many pixels of the part `area` differ from `want` by more than `tolerance` in a channel,
/// drawn tile by tile. `None` when the part cannot be drawn.
fn count_unlike(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    c: &Canvas,
    area: [i32; 4],
    want: [u8; 3],
    tolerance: u8,
) -> Option<u64> {
    let mut count = 0u64;
    let drawn = draw(b, page, c, area, &mut |t| {
        for y in t.y..t.y + t.h {
            for x in t.x..t.x + t.w {
                let px = t.rgb(x, y);
                if (0..3).any(|i| px[i].abs_diff(want[i]) > tolerance) {
                    count += 1;
                }
            }
        }
        true
    });
    drawn.then_some(count)
}

/// The part `area` drawn into one buffer of RGB pixels, row by row, when it has at most `max`
/// pixels. `None` when it is bigger or cannot be drawn.
pub(crate) fn snapshot(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    c: &Canvas,
    area: [i32; 4],
    max: i64,
) -> Option<Vec<[u8; 3]>> {
    let total = pixels(area);
    if total > max {
        return None;
    }
    let width = (area[2] - area[0]).max(0) as usize;
    let mut out = vec![[255u8; 3]; total as usize];
    let drawn = draw(b, page, c, area, &mut |t| {
        for y in t.y..t.y + t.h {
            for x in t.x..t.x + t.w {
                out[(y - area[1]) as usize * width + (x - area[0]) as usize] = t.rgb(x, y);
            }
        }
        true
    });
    drawn.then_some(out)
}

/// Sets every object of the page, at every depth of its forms, to draw what it draws as opaque
/// black ink: its fill and its stroke black and opaque (an image and a form object opaque, a
/// stencil black), its blend mode normal, and text that draws nothing (render mode 3) or only
/// clips (4 to 7) filled or stroked as it would be without the clip. In memory only: the caller
/// draws the page from this handle and never writes it. `false` when an object could not be
/// reached or changed (nothing can be said of the drawing then).
pub(crate) fn neutralise(b: &dyn PdfiumLibraryBindings, page: FPDF_PAGE) -> bool {
    // SAFETY (every call below): the page is open and the objects are its own.
    let count = unsafe { b.FPDFPage_CountObjects(page) };
    if count < 0 {
        return false;
    }
    let mut todo: Vec<(FPDF_PAGEOBJECT, usize)> = (0..count)
        .map(|i| (unsafe { b.FPDFPage_GetObject(page, i) }, 0))
        .collect();
    while let Some((o, depth)) = todo.pop() {
        if o.is_null() {
            return false;
        }
        let ok = unsafe {
            b.is_true(b.FPDFPageObj_SetFillColor(o, 0, 0, 0, 255))
                && b.is_true(b.FPDFPageObj_SetStrokeColor(o, 0, 0, 0, 255))
        };
        if !ok {
            return false;
        }
        unsafe { b.FPDFPageObj_SetBlendMode(o, "Normal") };
        match unsafe { b.FPDFPageObj_GetType(o) } {
            OBJ_TEXT => {
                let mode = unsafe { b.FPDFTextObj_GetTextRenderMode(o) };
                let drawn = match mode {
                    // Fill, stroke, both: as they are.
                    0..=2 => mode,
                    // Invisible, or fill and clip: filled.
                    3 | 4 | 7 => 0,
                    // Stroke and clip, fill and stroke and clip.
                    5 => 1,
                    6 => 2,
                    _ => return false,
                };
                if drawn != mode && !b.is_true(unsafe { b.FPDFTextObj_SetTextRenderMode(o, drawn) })
                {
                    return false;
                }
            }
            OBJ_FORM => {
                if depth >= MAX_FORM_DEPTH {
                    return false;
                }
                let n = unsafe { b.FPDFFormObj_CountObjects(o) };
                if n < 0 {
                    return false;
                }
                for k in 0..n {
                    todo.push((
                        unsafe { b.FPDFFormObj_GetObject(o, k as c_ulong) },
                        depth + 1,
                    ));
                }
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_counts_its_pixels_and_an_empty_one_none() {
        assert_eq!(pixels([0, 0, 10, 20]), 200);
        assert_eq!(pixels([5, 5, 5, 20]), 0);
        assert_eq!(pixels([10, 0, 5, 20]), 0);
        assert_eq!(pixels([0, 7, 3, 2]), 0);
        assert_eq!(pixels([-2, -3, 2, 3]), 24);
    }

    #[test]
    fn a_part_is_checkable_with_four_pixels_each_way() {
        assert!(checkable([0, 0, 4, 4]));
        assert!(checkable([10, 20, 400, 24]));
        assert!(!checkable([0, 0, 3, 400]));
        assert!(!checkable([0, 0, 400, 3]));
        assert!(!checkable([5, 5, 5, 5]));
        assert!(!checkable([9, 0, 5, 9]));
        assert_eq!(MIN_SIDE * MIN_SIDE, 16);
    }
}
