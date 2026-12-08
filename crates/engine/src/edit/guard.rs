//! The look of a page, to see that a change to a picture left the rest of the page as it was.
//!
//! The change control of `changecheck` compares what PDFium reports of each object (its place, its
//! colours, whether it is transparent, its data), and that is not all that makes a page look as it
//! does: PDFium writes a page again from its objects when a picture is changed, and a graphics state
//! it cannot write (a soft mask, say), the spacing of words, a gradient, a pattern or an inline image
//! can be lost on the way without any object reporting a difference. So the page is also drawn, before
//! and after, at a fixed size, and the two drawings must be the same everywhere but where the change
//! was meant to be: in the boxes of the picture before and after it.
//!
//! The drawings are of the page as PDFium draws it for the reader, at most [`LOOK_SIDE`] pixels on
//! the longer side. A pixel counts as different when a channel differs by more than [`TOLERANCE`]
//! (out of 255); the numbers a page holds are written with a few digits, so a drawing after a rewrite
//! may differ from the one before by a hair in the edge of a letter, and by nothing that is
//! seen. Nothing outside the boxes may differ.

use pdfium_render::prelude::*;

/// Pixels on the longer side of a drawing.
pub(crate) const LOOK_SIDE: f32 = 1000.0;
/// How much a channel may differ before a pixel counts as different (of 255).
pub(crate) const TOLERANCE: u8 = 8;
/// Pixels added to each side of a box that is left out of the comparison, for the edge that is
/// drawn with a blend of the picture and what is behind it.
const PAD: f32 = 3.0;

/// A page drawn at a fixed size.
pub(crate) struct Look {
    pub width: usize,
    pub height: usize,
    /// The size of the page as it is drawn, in points.
    pub page: [f32; 2],
    pub rgba: Vec<u8>,
}

/// Draws a page.
pub(crate) fn look(document: &PdfDocument<'_>, page: u32) -> Result<Look, String> {
    let pages = document.pages();
    let page = pages
        .get(i32::try_from(page).map_err(|_| "no such page".to_string())?)
        .map_err(|_| "the page could not be read".to_string())?;
    let (w, h) = (page.width().value, page.height().value);
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
        return Err("the page has no usable size".to_string());
    }
    let scale = LOOK_SIDE / w.max(h);
    let size = |v: f32| (v * scale).round().clamp(1.0, LOOK_SIDE) as i32;
    let (width, height) = (size(w), size(h));
    let config = PdfRenderConfig::new().set_target_size(width, height);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|_| "the page could not be drawn".to_string())?;
    if bitmap.width() != width || bitmap.height() != height {
        return Err("the page was drawn at a wrong size".to_string());
    }
    Ok(Look {
        width: width as usize,
        height: height as usize,
        page: [w, h],
        rgba: bitmap.as_rgba_bytes(),
    })
}

/// The most pixels of a drawing of the content alone ([`bare`]).
const BARE_PIXELS: f32 = 16_000_000.0;

/// Draws the content of a page alone (no annotations, no form fields) on white, at twice its size
/// in points or less (at most [`BARE_PIXELS`] pixels): what is left inside a region once the
/// objects it meets are gone must be the page and nothing else (see [`inked_inside`]).
pub(crate) fn bare(document: &PdfDocument<'_>, page: u32) -> Result<Look, String> {
    let pages = document.pages();
    let page = pages
        .get(i32::try_from(page).map_err(|_| "no such page".to_string())?)
        .map_err(|_| "the page could not be read".to_string())?;
    let (w, h) = (page.width().value, page.height().value);
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
        return Err("the page has no usable size".to_string());
    }
    let scale = (BARE_PIXELS / (w * h)).sqrt().min(2.0);
    let size = |v: f32| ((v * scale).round() as i32).max(1);
    let (width, height) = (size(w), size(h));
    let config = PdfRenderConfig::new()
        .set_target_size(width, height)
        .render_annotations(false)
        .render_form_data(false)
        .set_clear_color(PdfColor::WHITE);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|_| "the page could not be drawn".to_string())?;
    if bitmap.width() != width || bitmap.height() != height {
        return Err("the page was drawn at a wrong size".to_string());
    }
    Ok(Look {
        width: width as usize,
        height: height as usize,
        page: [w, h],
        rgba: bitmap.as_rgba_bytes(),
    })
}

/// How many pixels inside a box `[left, top, right, bottom]` on the drawn page (in points), less one
/// pixel at each side for the blend of an edge next to it, are not white: something is drawn there.
/// A box with no inside has no pixels.
pub(crate) fn inked_inside(look: &Look, rect: [f32; 4]) -> usize {
    if look.rgba.len() != look.width * look.height * 4 {
        return usize::MAX;
    }
    let sx = look.width as f32 / look.page[0];
    let sy = look.height as f32 / look.page[1];
    let low = |v: f32, max: usize| ((v.max(0.0).ceil() as usize) + 1).min(max);
    let high = |v: f32, max: usize| (v.max(0.0).floor() as usize).saturating_sub(1).min(max);
    let (x0, y0) = (
        low(rect[0] * sx, look.width),
        low(rect[1] * sy, look.height),
    );
    let (x1, y1) = (
        high(rect[2] * sx, look.width),
        high(rect[3] * sy, look.height),
    );
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let at = (y * look.width + x) * 4;
            if look.rgba[at..at + 3].iter().any(|v| 255 - *v > TOLERANCE) {
                count += 1;
            }
        }
    }
    count
}

/// The part of a drawing that is left out of the comparison for a box `[left, top, right, bottom]` on
/// the drawn page (in points): `[x0, y0, x1, y1]` in pixels, with the padding, kept in the drawing.
fn pixels_of(look: &Look, rect: [f32; 4]) -> [usize; 4] {
    let sx = look.width as f32 / look.page[0];
    let sy = look.height as f32 / look.page[1];
    let low = |v: f32, max: usize| (v.max(0.0).floor() as usize).min(max);
    let high = |v: f32, max: usize| (v.max(0.0).ceil() as usize).min(max);
    [
        low(rect[0] * sx - PAD, look.width),
        low(rect[1] * sy - PAD, look.height),
        high(rect[2] * sx + PAD, look.width),
        high(rect[3] * sy + PAD, look.height),
    ]
}

/// How many pixels differ between two drawings outside the given boxes (`[left, top, right,
/// bottom]` on the drawn page, in points). Drawings of different sizes differ in every pixel.
pub(crate) fn differing_outside(a: &Look, b: &Look, skips: &[[f32; 4]]) -> usize {
    if (a.width, a.height) != (b.width, b.height)
        || a.rgba.len() != b.rgba.len()
        || a.rgba.len() != a.width * a.height * 4
    {
        return usize::MAX;
    }
    let skips: Vec<[usize; 4]> = skips.iter().map(|r| pixels_of(a, *r)).collect();
    let mut count = 0usize;
    for y in 0..a.height {
        let row = y * a.width * 4..(y + 1) * a.width * 4;
        let (ra, rb) = (&a.rgba[row.clone()], &b.rgba[row]);
        if ra == rb {
            continue;
        }
        for x in 0..a.width {
            if skips
                .iter()
                .any(|s| x >= s[0] && x < s[2] && y >= s[1] && y < s[3])
            {
                continue;
            }
            let (p, q) = (&ra[x * 4..x * 4 + 4], &rb[x * 4..x * 4 + 4]);
            if (0..4).any(|i| p[i].abs_diff(q[i]) > TOLERANCE) {
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(width: usize, height: usize) -> Look {
        Look {
            width,
            height,
            page: [width as f32, height as f32],
            rgba: vec![255; width * height * 4],
        }
    }

    fn paint(look: &mut Look, x: usize, y: usize, value: u8) {
        let at = (y * look.width + x) * 4;
        look.rgba[at..at + 3].fill(value);
    }

    #[test]
    fn equal_drawings_differ_nowhere() {
        let a = blank(40, 30);
        assert_eq!(differing_outside(&a, &blank(40, 30), &[]), 0);
    }

    #[test]
    fn a_pixel_outside_the_boxes_counts_and_one_inside_does_not() {
        let a = blank(100, 100);
        let mut b = blank(100, 100);
        paint(&mut b, 50, 50, 0);
        assert_eq!(differing_outside(&a, &b, &[]), 1);
        assert_eq!(differing_outside(&a, &b, &[[40.0, 40.0, 60.0, 60.0]]), 0);
        // Each side of a box is held: the padding is three pixels, and no more.
        let skip = [[40.0, 40.0, 60.0, 60.0]];
        for (x, y, inside) in [
            (37, 50, true),
            (36, 50, false),
            (62, 50, true),
            (63, 50, false),
            (50, 37, true),
            (50, 36, false),
            (50, 62, true),
            (50, 63, false),
        ] {
            let mut c = blank(100, 100);
            paint(&mut c, x, y, 0);
            assert_eq!(
                differing_outside(&a, &c, &skip),
                usize::from(!inside),
                "{x},{y}"
            );
        }
    }

    #[test]
    fn a_hair_of_difference_is_let_through_and_a_visible_one_is_not() {
        let a = blank(10, 10);
        for (value, counts) in [(255 - TOLERANCE, false), (254 - TOLERANCE, true)] {
            let mut b = blank(10, 10);
            paint(&mut b, 3, 3, value);
            assert_eq!(
                differing_outside(&a, &b, &[]),
                usize::from(counts),
                "{value}"
            );
        }
        // The alpha channel counts too.
        let mut b = blank(10, 10);
        b.rgba[3] = 0;
        assert_eq!(differing_outside(&a, &b, &[]), 1);
    }

    #[test]
    fn every_differing_pixel_is_counted() {
        let a = blank(30, 20);
        let mut b = blank(30, 20);
        for x in 0..30 {
            paint(&mut b, x, 4, 0);
        }
        paint(&mut b, 3, 15, 10);
        assert_eq!(differing_outside(&a, &b, &[]), 31);
    }

    #[test]
    fn ink_inside_a_box_is_counted_and_its_edge_pixels_are_not() {
        let mut look = blank(100, 100);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 0);
        // The edge pixel on each side is left out; the next one counts.
        paint(&mut look, 10, 20, 0);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 0);
        paint(&mut look, 11, 20, 0);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 1);
        paint(&mut look, 28, 20, 0);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 2);
        paint(&mut look, 29, 20, 0);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 2);
        // A hair of grey is no ink; a visible grey is.
        paint(&mut look, 20, 15, 255 - TOLERANCE);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 2);
        paint(&mut look, 20, 16, 254 - TOLERANCE);
        assert_eq!(inked_inside(&look, [10.0, 10.0, 30.0, 30.0]), 3);
        // A box with no inside, and one off the drawing.
        assert_eq!(inked_inside(&look, [20.0, 20.0, 21.0, 21.0]), 0);
        assert_eq!(inked_inside(&look, [200.0, 200.0, 300.0, 300.0]), 0);
        let mut broken = blank(10, 10);
        broken.rgba.pop();
        assert_eq!(inked_inside(&broken, [0.0, 0.0, 10.0, 10.0]), usize::MAX);
    }

    #[test]
    fn drawings_of_other_sizes_differ_everywhere() {
        assert_eq!(
            differing_outside(&blank(10, 10), &blank(10, 11), &[]),
            usize::MAX
        );
        let mut broken = blank(10, 10);
        broken.rgba.pop();
        assert_eq!(differing_outside(&blank(10, 10), &broken, &[]), usize::MAX);
    }

    #[test]
    fn boxes_are_kept_inside_the_drawing_and_scaled_by_the_page() {
        let mut look = blank(200, 100);
        // A page of 100 by 50 points drawn at twice the size.
        look.page = [100.0, 50.0];
        assert_eq!(pixels_of(&look, [10.0, 5.0, 20.0, 10.0]), [17, 7, 43, 23]);
        assert_eq!(
            pixels_of(&look, [-50.0, -50.0, 500.0, 500.0]),
            [0, 0, 200, 100]
        );
        // The two directions are scaled each by its own factor (2 across, 4 down).
        look.page = [100.0, 25.0];
        assert_eq!(pixels_of(&look, [10.0, 5.0, 20.0, 10.0]), [17, 17, 43, 43]);
    }
}
