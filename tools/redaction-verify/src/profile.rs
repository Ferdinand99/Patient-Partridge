//! The strict profile of the region check.
//!
//! The check of a region gives exit status 0 only when every page (its content, and the forms,
//! annotation appearances, soft mask groups, patterns and Type 3 glyph procedures that it draws)
//! lies inside this profile, which the tool understands fully. Whatever is outside it is "could not
//! check" (exit status 2). The profile is an allow-list: a reader that does something else with a
//! feature is of no concern, because the feature is not in it. When in doubt, a feature is left out.
//!
//! What is inside:
//!
//! 1. **Operators.** Every operator of a content stream is one of the operators of the PDF
//!    specification (Table A.1), with exactly the number and the types of operands that the
//!    specification gives: numbers are finite, an integer operand has no fraction, `TJ` shows
//!    only strings and numbers. An operator that is not in the table is refused, except between
//!    `BX` and `EX` in the walk (the x-ray copy refuses it there too: it cannot be rewritten).
//!    Readers differ on extra operands (Poppler takes the last, and says nothing), so none are
//!    accepted ([`operand_problem`]).
//! 2. **Matrices and boxes.** A `/Matrix`, `/BBox`, `/Rect` or `/FontMatrix` is exactly six (a
//!    matrix) or four (a box) finite numbers, no more, no fewer, nothing else ([`exact_numbers`]).
//!    A form has a `/BBox`.
//! 3. **Type 3 fonts.** The `/FontMatrix` has no rotation, skew or zero scale, the `/Widths` fit
//!    `/FirstChar`..`/LastChar`, and every shown code is named by `/Differences` and has a glyph
//!    procedure that can be read and is walked: a Type 3 glyph paints what its procedure says,
//!    where the pen puts it, and the pen follows the widths that the file gives.
//! 4. **Annotations.** An annotation with the NoRotate flag on a page that is turned is refused
//!    when it lies near a region (the walk cannot place its appearance). An annotation that a
//!    viewer draws from its own entries over a region is a leak when it has text, and refused when
//!    it has none.
//! 5. **Resources.** A font, form, image, graphics state, pattern or shading that a content stream
//!    names and the resources do not have is refused.
//! 6. **What the x-ray copy can neutralise.** A shading (`sh`) of a type other than 2 or 3 that
//!    can reach a region, a form drawn with a matrix that collapses it (its box cannot be widened),
//!    and an operator between `BX` and `EX` that is not in the table are refused.
//! 7. **Images.** Every image under a region is compared sample by sample with its masks (the x-ray
//!    copy draws no image). One that is not covered is refused: a codec or colour space that is not
//!    decoded, a JPEG block that the edge of the region cuts, an inline image with a filter or a
//!    mask, a collapsed matrix, an image in a tiling pattern (also through a nested pattern, a form,
//!    a soft mask group or a Type 3 glyph in it), an image of a Type 3 glyph whose place is not
//!    known.
//!
//! Not in the profile, because the render of the x-ray copy decides it: where the glyphs of a font
//! are drawn. Fonts are not read for their metrics, their programs are not parsed, and no font
//! is refused.
//!
//! The contract with the redaction engine is in the README: once the box is taken away, no
//! renderer may draw anything inside the region.

use crate::pdfobj::{Doc, Obj};

pub use partridge_pdftext::ops::{is_known, operand_problem};

/// The numbers of an array of exactly `n` entries that are all finite numbers (references
/// followed), or `None`.
pub fn exact_numbers(o: &Obj, doc: &Doc, n: usize) -> Option<Vec<f64>> {
    let a = doc.resolve(o).array()?;
    if a.len() != n {
        return None;
    }
    a.iter()
        .map(|x| doc.resolve(x).num().filter(|v| v.is_finite()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::for_each_op;

    fn problems(content: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for_each_op(content, &mut |op| {
            if let Some(p) = operand_problem(op) {
                out.push(p);
            }
        });
        out
    }

    #[test]
    fn the_operands_that_the_specification_gives_are_accepted() {
        let ok = b"q 1 0 0 1 10 20 cm /F1 12 Tf 0 g 1 0 0 rg 0 0 0 1 k [3 2] 0 d 2 w 1 j 0 J 10 M \
                   BT 70 80 Td (x) Tj [(a) -20 (b)] TJ 1 2 (c) \" (d) ' ET /Im1 Do /GS1 gs \
                   0.1 0.2 0.3 sc /P1 scn 0.5 /P1 scn 0 0 1 1 re f Q /OC /oc1 BDC EMC 500 0 d0 \
                   BX /Foo 1 foo EX";
        let p = problems(ok);
        assert!(p.is_empty(), "{p:?}");
    }

    #[test]
    fn an_operator_with_too_many_too_few_or_wrong_operands_is_refused() {
        for bad in [
            "/Blank /Fm1 Do",
            "[] [(x)] TJ",
            "/F1 /F7 12 Tf",
            "0.1 60 w",
            "1 2 3 cm",
            "1 q",
            "1.5 j",
            "9 Tr",
            "[(x) /N] TJ",
            "(x) 1 Tj",
            "1 2 3 4 5 6 7 cm",
            "/A 1 2 3 d",
            "0 0 0 0 rg",
            "/P1 1 sc",
            "1 /P1 /P2 scn",
            "true Tj",
            "1e400000 w",
        ] {
            assert!(
                !problems(bad.as_bytes()).is_empty(),
                "{bad} must be refused"
            );
        }
        assert!(is_known(b"Tj") && is_known(b"scn") && !is_known(b"zork"));
    }

    #[test]
    fn a_matrix_is_exactly_six_numbers() {
        let doc = Doc::scan(b"");
        let arr = |v: Vec<f64>| Obj::Array(v.into_iter().map(Obj::Real).collect());
        assert!(exact_numbers(&arr(vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), &doc, 6).is_some());
        assert!(exact_numbers(&arr(vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]), &doc, 6).is_none());
        assert!(exact_numbers(&arr(vec![1.0, 0.0, 0.0, 1.0, 0.0]), &doc, 6).is_none());
        assert!(exact_numbers(&arr(vec![f64::INFINITY, 0.0, 0.0, 1.0]), &doc, 4).is_none());
        let mixed = Obj::Array(vec![
            Obj::Int(1),
            Obj::Name("x".into()),
            Obj::Int(2),
            Obj::Int(3),
        ]);
        assert!(exact_numbers(&mixed, &doc, 4).is_none());
        assert!(exact_numbers(&Obj::Int(1), &doc, 4).is_none());
    }
}
