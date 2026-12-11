//! The geometry of marks: a mark as a box in the page's default user space, whatever the page's
//! rotation, crop box or `/UserUnit`, and when a box meets it.
//!
//! A mark from the window is a box on the page as it is shown (`[left, top, right, bottom]` in
//! points from its top left). The map of the page as PDFium draws it ([`Frame`], found from three
//! probes of `FPDF_PageToDevice`) takes it back to user space: it follows the rotation (a quarter
//! turn at a time) and the crop box (which need not start at zero), and it is in default units, as
//! PDFium itself places and draws objects: `/UserUnit` scales neither, so a region and the objects
//! it meets are compared in the same units.

use partridge_protocol::Mark;
use pdfium_render::prelude::*;

use crate::edit::image::Frame;

/// How far a region is grown before it is met (V5: the engine is stricter than the verifier).
pub const GROW: f32 = 1.0;

/// The box of `mark` in the page's default user space, `[x0, y0, x1, y1]` with `x0 < x1` and
/// `y0 < y1`; `None` for one that is not a box (the frame is the page's, for a mark on the page as
/// it is drawn).
pub(crate) fn user_rect(frame: &Frame, mark: &Mark) -> Option<[f32; 4]> {
    let r = if mark.drawn {
        frame.page_rect(mark.rect).map(|v| v as f32)
    } else {
        mark.rect
    };
    (r.iter().all(|v| v.is_finite()) && r[0] < r[2] && r[1] < r[3]).then_some(r)
}

/// The box of the page `page` as a reader shows it, in its default user space: its crop box within
/// its media box (PDFium's bounding box of the page). `None` when PDFium gives none.
pub(crate) fn page_box(b: &dyn PdfiumLibraryBindings, page: FPDF_PAGE) -> Option<[f32; 4]> {
    let mut r = FS_RECTF {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };
    // SAFETY: the page is loaded; `r` is written by the call.
    if !b.is_true(unsafe { b.FPDF_GetPageBoundingBox(page, &mut r) }) {
        return None;
    }
    ordered([r.left, r.bottom, r.right, r.top]).filter(|p| p[0] < p[2] && p[1] < p[3])
}

/// The part of the region `r` on the page whose box is `page` (both `[x0, y0, x1, y1]`): a region
/// is cut to what a reader shows of the page, in the engine, the self-check and the verifier
/// alike. `None` when nothing of it is on the page.
pub fn on_page(r: [f32; 4], page: [f32; 4]) -> Option<[f32; 4]> {
    let c = [
        r[0].max(page[0]),
        r[1].max(page[1]),
        r[2].min(page[2]),
        r[3].min(page[3]),
    ];
    (c[0] < c[2] && c[1] < c[3]).then_some(c)
}

/// `r` grown by `by` on every side.
pub fn grown(r: [f32; 4], by: f32) -> [f32; 4] {
    [r[0] - by, r[1] - by, r[2] + by, r[3] + by]
}

/// Whether two boxes `[x0, y0, x1, y1]` meet (touching counts; a box with no width or no height,
/// such as the bounds of a straight line, meets what it lies on).
pub fn meets(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// The regions with every group of regions that overlap (one with the next, at any length of
/// chain) made into the box that holds the group: a box drawn over one region of a group would
/// otherwise lie across another, which is then neither covered whole nor free of drawings.
pub fn merged(mut rs: Vec<[f32; 4]>) -> Vec<[f32; 4]> {
    loop {
        let mut joined = false;
        let mut out: Vec<[f32; 4]> = Vec::with_capacity(rs.len());
        for r in rs {
            match out.iter_mut().find(|o| overlap(**o, r)) {
                Some(o) => {
                    *o = [
                        o[0].min(r[0]),
                        o[1].min(r[1]),
                        o[2].max(r[2]),
                        o[3].max(r[3]),
                    ];
                    joined = true;
                }
                None => out.push(r),
            }
        }
        rs = out;
        if !joined {
            return rs;
        }
    }
}

/// As [`merged`], for regions that each say whether they are partial (see
/// `MarkKind::Partial`): a merged region is partial only when every region in it is (taking whole
/// objects is the stricter of the two).
pub fn merged_kinds(rs: Vec<([f32; 4], bool)>) -> Vec<([f32; 4], bool)> {
    let boxes = merged(rs.iter().map(|(r, _)| *r).collect());
    boxes
        .into_iter()
        .map(|m| {
            let partial = rs
                .iter()
                .filter(|(r, _)| meets(*r, m))
                .all(|(_, partial)| *partial);
            (m, partial)
        })
        .collect()
}

/// Whether two boxes share some area (or one edge: a box drawn over one would touch the other).
fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    meets(a, b)
}

/// A box of four numbers that are all finite, in order.
pub fn ordered(r: [f32; 4]) -> Option<[f32; 4]> {
    if !r.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some([
        r[0].min(r[2]),
        r[1].min(r[3]),
        r[0].max(r[2]),
        r[1].max(r[3]),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use partridge_protocol::MarkKind;

    #[test]
    fn boxes_meet_when_they_touch_or_overlap_and_not_otherwise() {
        let a = [0.0, 0.0, 10.0, 10.0];
        assert!(meets(a, [5.0, 5.0, 20.0, 20.0]));
        assert!(meets(a, [10.0, 0.0, 20.0, 10.0]));
        assert!(meets(a, [2.0, 2.0, 3.0, 3.0]));
        assert!(!meets(a, [10.5, 0.0, 20.0, 10.0]));
        assert!(!meets(a, [0.0, 10.5, 10.0, 20.0]));
        // A line with no height across the box.
        assert!(meets(a, [-5.0, 5.0, 15.0, 5.0]));
        // Grown by a point, a box half a point away is met.
        assert!(meets(grown(a, GROW), [10.5, 0.0, 20.0, 10.0]));
        assert!(!meets(grown(a, GROW), [11.5, 0.0, 20.0, 10.0]));
    }

    #[test]
    fn a_region_grows_on_every_side_and_a_box_with_no_size_is_no_mark() {
        assert_eq!(
            grown([10.0, 20.0, 30.0, 40.0], 1.0),
            [9.0, 19.0, 31.0, 41.0]
        );
        assert_eq!(
            grown([10.0, 20.0, 30.0, 40.0], 2.5),
            [7.5, 17.5, 32.5, 42.5]
        );
        let frame = Frame::identity_for_tests();
        let mark = |rect| Mark {
            page: 0,
            rect,
            kind: MarkKind::Objects,
            drawn: false,
        };
        assert_eq!(user_rect(&frame, &mark([1.0, 2.0, 1.0, 4.0])), None);
        assert_eq!(user_rect(&frame, &mark([1.0, 2.0, 3.0, 2.0])), None);
    }

    #[test]
    fn overlapping_regions_become_the_box_that_holds_them() {
        let rs = vec![
            [0.0, 0.0, 10.0, 10.0],
            [20.0, 0.0, 30.0, 10.0],
            [5.0, 5.0, 25.0, 8.0],
            [100.0, 100.0, 110.0, 110.0],
        ];
        assert_eq!(
            merged(rs),
            vec![[0.0, 0.0, 30.0, 10.0], [100.0, 100.0, 110.0, 110.0]]
        );
        assert_eq!(merged(vec![]), Vec::<[f32; 4]>::new());
    }

    #[test]
    fn a_mark_in_user_space_is_taken_as_it_is_and_a_broken_one_is_refused() {
        let frame = Frame::identity_for_tests();
        let mark = |rect, drawn| Mark {
            page: 0,
            rect,
            kind: MarkKind::Objects,
            drawn,
        };
        assert_eq!(
            user_rect(&frame, &mark([1.0, 2.0, 3.0, 4.0], false)),
            Some([1.0, 2.0, 3.0, 4.0])
        );
        assert_eq!(user_rect(&frame, &mark([3.0, 2.0, 1.0, 4.0], false)), None);
        assert_eq!(
            user_rect(&frame, &mark([f32::NAN, 2.0, 3.0, 4.0], false)),
            None
        );
        assert_eq!(ordered([3.0, 4.0, 1.0, 2.0]), Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(ordered([f32::INFINITY, 4.0, 1.0, 2.0]), None);
    }

    #[test]
    fn a_mark_on_the_drawn_page_is_taken_back_through_every_turn() {
        // A page of 100 by 200 points whose box starts at (10, 20), turned 0 to 3 quarters: the
        // frames PDFium gives for it (drawn = l * page + t).
        let cases: [([[f64; 2]; 2], [f64; 2]); 4] = [
            ([[1.0, 0.0], [0.0, -1.0]], [-10.0, 220.0]),
            ([[0.0, -1.0], [-1.0, 0.0]], [220.0, 110.0]),
            ([[-1.0, 0.0], [0.0, 1.0]], [110.0, -20.0]),
            ([[0.0, 1.0], [1.0, 0.0]], [-20.0, -10.0]),
        ];
        // The region of user space x 30..40, y 50..60.
        let region = [30.0f32, 50.0, 40.0, 60.0];
        for (l, t) in cases {
            let frame = Frame::new_for_tests(l, t);
            let drawn = frame.drawn_rect(region);
            let back = user_rect(
                &frame,
                &Mark {
                    page: 0,
                    rect: drawn,
                    kind: MarkKind::Objects,
                    drawn: true,
                },
            )
            .unwrap();
            for i in 0..4 {
                assert!((back[i] - region[i]).abs() < 1e-3, "{l:?} {back:?}");
            }
        }
    }
}
