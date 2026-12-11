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
    draw(document, page, true)
}

/// Draws the content of a page alone: no annotation and no form field is drawn. Drawing those makes
/// PDFium write an appearance for each that has none (a comment, a highlight, an ink drawing), into
/// the document it draws from; a redaction draws the page it works on this way, so that what it
/// writes holds no appearance it did not mean to add.
pub(crate) fn look_content(document: &PdfDocument<'_>, page: u32) -> Result<Look, String> {
    draw(document, page, false)
}

fn draw(document: &PdfDocument<'_>, page: u32, annotations: bool) -> Result<Look, String> {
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
    let config = PdfRenderConfig::new()
        .set_target_size(width, height)
        .render_annotations(annotations)
        .render_form_data(annotations);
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
    differing_outside_lines(a, b, skips, &[], 0.0, &[])
}

/// The distance of the point `(x, y)` from the line from `(x0, y0)` to `(x1, y1)` (`l`).
fn distance(l: [f32; 4], x: f32, y: f32) -> f32 {
    let (dx, dy) = (l[2] - l[0], l[3] - l[1]);
    let long = dx * dx + dy * dy;
    let t = if long > 0.0 {
        (((x - l[0]) * dx + (y - l[1]) * dy) / long).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (px, py) = (l[0] + t * dx - x, l[1] + t * dy - y);
    (px * px + py * py).sqrt()
}

/// As [`differing_outside`], and a pixel whose middle lies within `reach` pixels of one of the
/// lines `lines` (`[x0, y0, x1, y1]` on the drawn page, in points) is let through too, and so is a
/// pixel inside one of the boxes `shifted` (as the boxes of `skips`, with no padding) whose colour
/// in `b` lies, channel by channel, between the darkest and the lightest of the pixel and the
/// pixels next to it in `a` (within the tolerance): there the drawing may have moved by up to a
/// pixel, or blend two pixels next to each other, and nothing else (a picture drawn again in
/// pieces, each placed on the pixels by itself, resamples its samples a little differently).
pub(crate) fn differing_outside_lines(
    a: &Look,
    b: &Look,
    skips: &[[f32; 4]],
    lines: &[[f32; 4]],
    reach: f32,
    shifted: &[[f32; 4]],
) -> usize {
    if (a.width, a.height) != (b.width, b.height)
        || a.rgba.len() != b.rgba.len()
        || a.rgba.len() != a.width * a.height * 4
    {
        return usize::MAX;
    }
    let skips: Vec<[usize; 4]> = skips.iter().map(|r| pixels_of(a, *r)).collect();
    let sx = a.width as f32 / a.page[0];
    let sy = a.height as f32 / a.page[1];
    let lines: Vec<[f32; 4]> = lines
        .iter()
        .map(|l| [l[0] * sx, l[1] * sy, l[2] * sx, l[3] * sy])
        .collect();
    let shifted: Vec<[usize; 4]> = shifted
        .iter()
        .map(|r| {
            let low = |v: f32, max: usize| (v.max(0.0).floor() as usize).min(max);
            let high = |v: f32, max: usize| (v.max(0.0).ceil() as usize).min(max);
            [
                low(r[0] * sx, a.width),
                low(r[1] * sy, a.height),
                high(r[2] * sx, a.width),
                high(r[3] * sy, a.height),
            ]
        })
        .collect();
    // Whether `b` draws the pixel (x, y) within the colours `a` draws it and the pixels next to it
    // in, channel by channel (with the tolerance).
    let near = |x: usize, y: usize| {
        let q = &b.rgba[(y * a.width + x) * 4..(y * a.width + x) * 4 + 4];
        let (mut low, mut high) = ([u8::MAX; 4], [0u8; 4]);
        for ny in y.saturating_sub(1)..(y + 2).min(a.height) {
            for nx in x.saturating_sub(1)..(x + 2).min(a.width) {
                let p = &a.rgba[(ny * a.width + nx) * 4..(ny * a.width + nx) * 4 + 4];
                for i in 0..4 {
                    low[i] = low[i].min(p[i]);
                    high[i] = high[i].max(p[i]);
                }
            }
        }
        (0..4).all(|i| {
            q[i] >= low[i].saturating_sub(TOLERANCE) && q[i] <= high[i].saturating_add(TOLERANCE)
        })
    };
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
            if (0..4).any(|i| p[i].abs_diff(q[i]) > TOLERANCE)
                && !lines
                    .iter()
                    .any(|l| distance(*l, x as f32 + 0.5, y as f32 + 0.5) <= reach)
                && !(shifted
                    .iter()
                    .any(|s| x >= s[0] && x < s[2] && y >= s[1] && y < s[3])
                    && near(x, y))
            {
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Look {
        fn clone_for_tests(&self) -> Look {
            Look {
                width: self.width,
                height: self.height,
                page: self.page,
                rgba: self.rgba.clone(),
            }
        }
    }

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
    fn a_pixel_next_to_a_line_is_let_through_and_one_farther_off_is_not() {
        let a = blank(100, 100);
        // A line across the drawing at a slant, from (10, 10) to (90, 50).
        let line = [[10.0, 10.0, 90.0, 50.0]];
        for (x, y, near) in [
            // On the line: (50, 30) lies on it (its middle 0.5 off along x and y).
            (50, 30, true),
            // A pixel below: the middle (50.5, 31.5) is 1.12 off.
            (50, 31, true),
            // Two pixels below: 2.01 off.
            (50, 32, false),
            // Past the end of the line: (92, 50) is 2.5 off its end.
            (92, 50, false),
            (90, 50, true),
        ] {
            let mut b = blank(100, 100);
            paint(&mut b, x, y, 0);
            let n = differing_outside_lines(&a, &b, &[], &line, 1.5, &[]);
            assert_eq!(n == 0, near, "({x}, {y})");
            // Without the line, every one of them counts.
            assert_eq!(differing_outside(&a, &b, &[]), 1);
        }
        // The line is given in points: a drawing of half the page's size halves it.
        let mut half = blank(50, 50);
        half.page = [100.0, 100.0];
        let mut b = blank(50, 50);
        b.page = [100.0, 100.0];
        paint(&mut b, 25, 15, 0);
        assert_eq!(differing_outside_lines(&half, &b, &[], &line, 1.5, &[]), 0);
        assert_eq!(
            differing_outside_lines(&half, &b, &[], &[[10.0, 80.0, 90.0, 90.0]], 1.5, &[]),
            1
        );
    }

    #[test]
    fn inside_a_shifted_box_a_pixel_moved_by_one_is_let_through_and_a_new_colour_is_not() {
        // A dark column at x 20 before; after, it stands at x 21.
        let mut a = blank(60, 40);
        let mut b = blank(60, 40);
        for y in 0..40 {
            paint(&mut a, 20, y, 0);
            paint(&mut b, 21, y, 0);
        }
        let area = [[10.0, 10.0, 40.0, 30.0]];
        assert_eq!(differing_outside(&a, &b, &[]), 80);
        // Inside the box (rows 10..30) the move is let through; above and below it is not.
        assert_eq!(differing_outside_lines(&a, &b, &[], &[], 0.0, &area), 40);
        // Moved by two: not let through.
        let mut c = blank(60, 40);
        for y in 0..40 {
            paint(&mut c, 22, y, 0);
        }
        // Moved by two: only the side where it was is let through.
        assert_eq!(differing_outside_lines(&a, &c, &[], &[], 0.0, &area), 60);
        // A colour that is next to nothing like it: not let through.
        let mut d = a.clone_for_tests();
        paint(&mut d, 30, 20, 100);
        assert_eq!(differing_outside_lines(&a, &d, &[], &[], 0.0, &area), 1);
        // The same colour as a neighbour, or one between two neighbours: let through.
        paint(&mut d, 30, 20, 255);
        paint(&mut d, 21, 20, 0);
        paint(&mut d, 19, 21, 128);
        assert_eq!(differing_outside_lines(&a, &d, &[], &[], 0.0, &area), 0);
        // A colour past the lightest of the neighbours by more than the tolerance: not let through.
        let mut e = blank(60, 40);
        for y in 0..40 {
            for x in 0..60 {
                paint(&mut e, x, y, 100);
            }
        }
        let mut f = e.clone_for_tests();
        paint(&mut f, 30, 20, 100 + TOLERANCE);
        paint(&mut f, 31, 20, 100 + TOLERANCE + 1);
        assert_eq!(differing_outside_lines(&e, &f, &[], &[], 0.0, &area), 1);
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
