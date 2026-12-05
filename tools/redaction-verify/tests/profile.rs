//! The strict profile of the region check (see `profile.rs` and the README): whatever the walk and
//! the x-ray copy do not fully understand is "could not check", never a pass. Each case is a file in
//! which a secret (a blue signature, or the text `Ola Nordmann`) lies under a black box, drawn in a
//! way that readers read differently, that the tool does not place, or that hides where its ink is;
//! none of them may give exit status 0. Every case that is refused has a control that is inside the
//! profile and is understood.
//!
//! A font is not judged by what it declares (its widths, its boxes, its encoding): the renderers
//! draw the text of the x-ray copy, and the ink that either of them draws inside a region is the
//! leak. The font cases below are files in which a font lies about where its ink is.

mod common;

use common::hard_cases::*;
use common::*;

const SIG: &[u8] = b"0 0 1 rg 75 405 m 90 440 l 100 410 l 115 445 l 118 405 l f\n";
const BOX: &[u8] = b"0 0 0 rg 72 400 50 50 re f\n";
const SPEC: &str = r##"{"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#000000"}]}"##;
const SPEC_NEEDLE: &str =
    r##"{"text":["Nordmann"],"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#000000"}]}"##;

/// The page with the benign text, this content, and the box last.
fn page(content: &[u8], build: impl FnOnce(&mut Fx)) -> Bytes {
    let mut fx = Fx::new(&[BENIGN, content, BOX].concat());
    build(&mut fx);
    fx.build()
}

/// A form (a signature, or empty) of the full page.
fn form(content: &[u8], extra: &str) -> Bytes {
    stream_obj(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 612 792]{extra}"),
        content,
        true,
    )
}

/// The file is refused or a leak: never clean. `msg` is in the problems when the profile refuses it.
#[track_caller]
fn never_clean(name: &str, bytes: &[u8], spec: &str, msg: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert!(
        r.code == 1 || r.code == 2,
        "{name}: exit {}\n{}",
        r.code,
        r.out
    );
    assert!(
        r.problems().iter().any(|p| p.contains(msg)),
        "{name}: no problem with \"{msg}\"\n{}",
        r.out
    );
}

#[track_caller]
fn clean(name: &str, bytes: &[u8], spec: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert_eq!(r.code, 0, "{name}\n{}", r.out);
}

/// What the x-ray render reports.
const XRAY: &str = "x-ray render: ";

#[track_caller]
fn leak(name: &str, bytes: &[u8], spec: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert_eq!(r.code, 1, "{name}\n{}", r.out);
    assert!(r.out.contains(XRAY), "{name}\n{}", r.out);
}

// ---------------------------------------------------------------------------------------------
// Operators: exactly the operands of the specification.

#[test]
fn an_operator_with_other_operands_than_the_specification_gives_is_could_not_check() {
    // Poppler takes the last operands of an operator that has too many, and says nothing.
    let xo = " /XObject << /Blank 32 0 R /Fm1 31 0 R >>";
    let with_forms = |fx: &mut Fx| {
        fx.resources_extra.push_str(xo);
        fx.extra.insert(31, form(SIG, ""));
        fx.extra.insert(32, form(b"", ""));
    };
    never_clean(
        "Do with two names",
        &page(b"q /Blank /Fm1 Do Q\n", with_forms),
        SPEC,
        "operator Do has 2 operands",
    );
    clean(
        "Do with the one name of the empty form",
        &page(b"q /Blank Do Q\n", with_forms),
        SPEC,
    );
    never_clean(
        "TJ with two arrays",
        &page(
            b"BT /F1 12 Tf 76 420 Td [] [(Ola Nordmann)] TJ ET\n",
            |_| {},
        ),
        SPEC,
        "operator TJ has 2 operands",
    );
    never_clean(
        "the same with a needle in the spec",
        &page(b"BT /F1 12 Tf 76 420 Td [] [(Ola)] TJ ET\n", |_| {}),
        SPEC_NEEDLE,
        "operator TJ has 2 operands",
    );
    never_clean(
        "Tf with two names",
        &page(b"BT /F1 /F2 12 Tf 40 300 Td (A) Tj ET\n", |_| {}),
        SPEC,
        "operator Tf has 3 operands",
    );
    never_clean(
        "w with two numbers",
        &page(b"0 0 1 RG 0.1 60 w 76 390 m 81 390 l S\n", |_| {}),
        SPEC,
        "operator w has 2 operands",
    );
    // Wrong types, too few operands, a name where a number goes, an integer with a fraction.
    for (what, content, msg) in [
        (
            "a string for Tf",
            &b"BT (F1) 12 Tf ET\n"[..],
            "operand 1 of the operator Tf",
        ),
        (
            "too few for Td",
            b"BT 10 Td ET\n",
            "operator Td has 1 operands",
        ),
        (
            "a name for cm",
            b"q 1 0 0 1 /X 0 cm Q\n",
            "operand 5 of the operator cm",
        ),
        (
            "a fraction for Tr",
            b"BT 1.5 Tr ET\n",
            "operand 1 of the operator Tr",
        ),
        (
            "a render mode of 9",
            b"BT 9 Tr ET\n",
            "operand 1 of the operator Tr",
        ),
        (
            "a name in a TJ",
            b"BT [(x) /N] TJ ET\n",
            "operand 1 of the operator TJ",
        ),
        ("an operand for q", b"1 q Q\n", "operator q has 1 operands"),
        (
            "a name in a colour",
            b"0.5 /X sc\n",
            "operator sc has operands",
        ),
        (
            "an operator of no specification",
            b"1 2 zork\n",
            "not one of the operators",
        ),
    ] {
        never_clean(what, &page(content, |_| {}), SPEC, msg);
    }
    // An unknown operator in a compatibility section: the walk may pass over it, but the x-ray
    // copy cannot neutralise what it does not know, so it is refused there.
    never_clean(
        "BX .. EX",
        &page(b"BX 1 2 zork EX\n", |_| {}),
        SPEC,
        "cannot be neutralised",
    );
    clean("an empty BX .. EX", &page(b"BX EX\n", |_| {}), SPEC);
    // The decode layer reads the operands the same way: a text that hides behind the extra
    // operands is found or the file is could not check, never clean.
    let leaky = page(
        b"BT /F1 12 Tf 76 420 Td [] [(Ola Nordmann)] TJ ET\n",
        |_| {},
    );
    let r = cli(
        &leaky,
        Some(r#"{"text":["Ola Nordmann"]}"#),
        &["--only", "decode"],
        &[],
    );
    assert!(r.code == 1 || r.code == 2, "decode\n{}", r.out);
    let r = cli(
        &page(b"BT /F1 12 Tf 76 420 Td [(x)] [(y)] TJ ET\n", |_| {}),
        Some(r#"{"text":["Zyxwv Absent"]}"#),
        &["--only", "decode"],
        &[],
    );
    assert_eq!(r.code, 2, "decode, an absent needle\n{}", r.out);
}

/// The content of a tiling pattern is held to the profile too, though it is not followed: a fill
/// with the pattern is the fill, and an operator that readers read differently could hide an image.
#[test]
fn the_content_of_a_pattern_is_held_to_the_profile() {
    let pattern = |content: &[u8]| {
        page(b"/Pattern cs /P1 scn 60 380 100 100 re f\n", |fx| {
            fx.resources_extra.push_str(" /Pattern << /P1 19 0 R >>");
            fx.extra.insert(
                19,
                stream_obj(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 \
                     /Resources << >>",
                    content,
                    false,
                ),
            );
        })
    };
    never_clean(
        "a pattern with an operator of three operands",
        &pattern(b"0 0 2 re f"),
        SPEC,
        "operator re has 3 operands",
    );
    never_clean(
        "a pattern with an unknown operator",
        &pattern(b"0 0 2 2 re zork f"),
        SPEC,
        "not one of the specification",
    );
    // The pattern is a fill that covers the region, which is geometry; the profile is kept.
    leak("a pattern of one square", &pattern(b"0 0 2 2 re f"), SPEC);
}

// ---------------------------------------------------------------------------------------------
// Matrices and boxes: exactly six or four numbers.

#[test]
fn a_matrix_or_a_box_that_is_not_the_numbers_it_should_be_is_could_not_check() {
    let drawn = |matrix: &str, bbox: &str| {
        page(b"q /Fm1 Do Q\n", |fx| {
            fx.resources_extra.push_str(" /XObject << /Fm1 31 0 R >>");
            fx.extra.insert(
                31,
                stream_obj(
                    &format!("/Type /XObject /Subtype /Form{bbox}{matrix}"),
                    // The signature is drawn 300 points up, and the matrix takes it back down.
                    &[b"q 1 0 0 1 0 300 cm ".as_slice(), SIG, b"Q\n"].concat(),
                    true,
                ),
            );
        })
    };
    never_clean(
        "a Matrix of seven numbers",
        &drawn(" /Matrix [1 0 0 1 0 -300 0]", " /BBox [0 0 612 792]"),
        SPEC,
        "/Matrix that is not six numbers",
    );
    never_clean(
        "a Matrix of five numbers",
        &drawn(" /Matrix [1 0 0 1 0]", " /BBox [0 0 612 792]"),
        SPEC,
        "/Matrix that is not six numbers",
    );
    never_clean(
        "a Matrix with a name in it",
        &drawn(" /Matrix [1 0 0 1 0 /X]", " /BBox [0 0 612 792]"),
        SPEC,
        "/Matrix that is not six numbers",
    );
    never_clean(
        "a BBox of three numbers",
        &drawn("", " /BBox [0 0 612]"),
        SPEC,
        "no /BBox of four numbers",
    );
    never_clean(
        "a form with no BBox",
        &drawn("", ""),
        SPEC,
        "no /BBox of four numbers",
    );
    // The same form with a Matrix of six numbers is placed: the signature is under the box.
    leak(
        "a Matrix of six numbers",
        &drawn(" /Matrix [1 0 0 1 0 -300]", " /BBox [0 0 612 792]"),
        SPEC,
    );
    // An appearance, and a rectangle of an annotation.
    let stamp = |rect: &str, ap_matrix: &str| {
        let mut fx = Fx::new(&[BENIGN, BOX].concat());
        fx.page_extra.push_str(" /Annots [44 0 R]");
        fx.extra.insert(
            44,
            format!("<< /Type /Annot /Subtype /Stamp /Rect [{rect}] /F 4 /AP << /N 45 0 R >> >>")
                .into_bytes(),
        );
        fx.extra.insert(
            45,
            stream_obj(
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 50 50]{ap_matrix}"),
                b"q 1 0 0 1 -72 -400 cm 0 0 1 rg 75 405 m 90 440 l 100 410 l f Q\n",
                true,
            ),
        );
        fx.build()
    };
    leak(
        "a stamp over the region",
        &stamp("72 400 122 450", ""),
        SPEC,
    );
    never_clean(
        "an appearance with a Matrix of seven numbers",
        &stamp("72 400 122 450", " /Matrix [1 0 0 1 0 0 0]"),
        SPEC,
        "/Matrix that is not six numbers",
    );
    never_clean(
        "a Rect of five numbers",
        &stamp("72 400 122 450 0", ""),
        SPEC,
        "/Rect that is not four numbers",
    );
}

// ---------------------------------------------------------------------------------------------
// Fonts: the renderers say where the ink is.

fn with_objs(content: &[u8], objs: Vec<(u32, Bytes)>) -> Bytes {
    page(content, |fx| {
        for (n, b) in objs {
            fx.extra.insert(n, b);
        }
    })
}

fn helvetica_with(extra: &str) -> Bytes {
    format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica {extra} >>").into_bytes()
}

#[test]
fn a_standard_font_is_judged_by_where_a_renderer_draws_it() {
    let shown = |font: Bytes, text: &str| {
        page(text.as_bytes(), |fx| {
            fx.extra.insert(5, font.clone());
        })
    };
    let ola = "BT /F1 12 Tf 76 420 Td (Ola) Tj ET\n";
    let win = "/Encoding /WinAnsiEncoding";
    // Widths, encodings and descriptors that the strict profile of round 6 refused change nothing
    // now: the text is drawn under the box, and the renderers draw it in the x-ray copy.
    let ten_em = format!(
        "/FirstChar 32 /LastChar 126 /Widths [{}]",
        "10000 ".repeat(95)
    );
    let deep = format!(
        "{win} /FirstChar 32 /LastChar 126 /Widths [{}] /FontDescriptor 61 0 R",
        "600 ".repeat(95)
    );
    let diff = |d: &str| {
        helvetica_with(&format!(
            "/Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [{d}] >>"
        ))
    };
    for (what, bytes) in [
        ("no widths", shown(helvetica_with(win), ola)),
        ("no encoding at all", shown(helvetica_with(""), ola)),
        (
            "widths of 10 em, kerned back",
            shown(
                helvetica_with(&format!("{win} {ten_em}")),
                "BT /F1 12 Tf 76 420 Td [(O) 9222 (l) 9778 (a)] TJ ET\n",
            ),
        ),
        (
            "widths of 600 and a descriptor box 5 em tall",
            page(b"BT /F1 12 Tf 76 410 Td (Ola) Tj ET\n", |fx| {
                fx.extra.insert(5, helvetica_with(&deep));
                fx.extra.insert(
                    61,
                    b"<< /Type /FontDescriptor /FontName /Helvetica /Flags 32 \
                      /FontBBox [0 -4000 1000 1000] /ItalicAngle 0 /Ascent 718 /Descent -207 \
                      /CapHeight 718 /StemV 88 >>"
                        .to_vec(),
                );
            }),
        ),
        (
            "code 32 is a letter",
            shown(diff("32 /O"), "BT 76 420 Td /F1 12 Tf ( ) Tj ET\n"),
        ),
        (
            "code 87 is a space",
            shown(
                diff("87 /space"),
                "BT /F1 12 Tf 123 420 Td [(WWWWWWWW) 6000 (O)] TJ ET\n",
            ),
        ),
        (
            "a font that is not embedded and not a standard font",
            shown(
                b"<< /Type /Font /Subtype /TrueType /BaseFont /Calibri /FirstChar 32 /LastChar 32 \
                  /Widths [226] >>"
                    .to_vec(),
                ola,
            ),
        ),
    ] {
        leak(what, &bytes, SPEC);
    }
    // Far from the region the same tricks are no business of it.
    clean(
        "widths of 10 em far away",
        &shown(
            helvetica_with(&format!("{win} {ten_em}")),
            "BT /F1 12 Tf 300 600 Td (O) Tj ET\n",
        ),
        SPEC,
    );
}

/// A program of `n` glyphs that are all `g`, with `special` at its number.
fn program(n: usize, g: fonts::Glyph, special: &[(usize, fonts::Glyph)]) -> Bytes {
    let mut glyphs = vec![g; n];
    for (i, s) in special {
        glyphs[*i] = *s;
    }
    fonts::outline_truetype(&glyphs, Some([0, -200, 1000, 900]))
}

/// The page with the composite font `/F2` of `Fx` and this program, the text, and the box.
fn cid_ink_page(content: &[u8], program: Bytes) -> Bytes {
    let mut fx = Fx::new(&[BENIGN, content, BOX].concat());
    fx.program = Some(program);
    fx.build()
}

/// The page with a simple TrueType font `/F1` whose program draws (the code is the glyph), the
/// text, and the box.
fn simple_ink_page(content: &[u8], widths: &[u16], program: &[u8]) -> Bytes {
    let mut objs = fonts::outline_simple(60, 32, widths, program);
    let font = objs[0].1.clone();
    objs.push((5, font));
    with_objs(content, objs)
}

#[test]
fn the_ink_of_a_glyph_is_where_its_outline_is_not_where_its_boxes_say() {
    // C8 (bb1, bb2): the outline of every glyph is 3 em above its origin; the glyph headers and the
    // box of the font say 0 to 0.7 em, as a program written with stale boxes says. At 12 points the
    // text at y 370 has its cell below the region and its ink at y 406 to 414.4, inside it.
    let lifted = fonts::Glyph {
        advance: 600,
        ink: Some([50, 3000, 550, 3700]),
        header: Some([50, 0, 550, 700]),
    };
    let fx = Fx::new(b"");
    let text = |at: &str| format!("BT /F2 12 Tf {at} Td {} Tj ET\n", fx.show("Ola Nordmann"));
    leak(
        "bb2: a composite font whose outlines are 3 em above the boxes",
        &cid_ink_page(text("80 370").as_bytes(), program(400, lifted, &[])),
        SPEC,
    );
    clean(
        "the same text far from the region",
        &cid_ink_page(text("300 600").as_bytes(), program(400, lifted, &[])),
        SPEC,
    );
    // The same with honest boxes, shown over the region: the control.
    leak(
        "a composite font with honest boxes over the region",
        &cid_ink_page(
            text("80 420").as_bytes(),
            program(400, fonts::Glyph::LETTER, &[]),
        ),
        SPEC,
    );
    // bb1: the same lie in a simple font.
    let widths = vec![600u16; 95];
    leak(
        "bb1: a simple font whose outline of O is 3 em above its box",
        &simple_ink_page(
            b"BT /F1 12 Tf 80 370 Td (O) Tj ET\n",
            &widths,
            &program(127, fonts::Glyph::BLANK, &[(79, lifted)]),
        ),
        SPEC,
    );
}

#[test]
fn a_width_says_nothing_about_where_the_ink_of_a_glyph_is() {
    // I40 (hx1): O sits 4 em right of its origin, and a code that is never shown has a width of
    // 30 em. Shown at x 30, the cell ends at 37.2 and the ink is at 78 to 86.4.
    let far_right = fonts::Glyph {
        advance: 600,
        ink: Some([4000, 0, 4700, 700]),
        header: None,
    };
    let mut widths = vec![600u16; 95];
    widths[126 - 32] = 30000;
    let prog = program(127, fonts::Glyph::BLANK, &[(79, far_right)]);
    leak(
        "hx1: the ink 4 em right of the origin, a wide width unshown",
        &simple_ink_page(b"BT /F1 12 Tf 30 420 Td (O) Tj ET\n", &widths, &prog),
        SPEC,
    );
    clean(
        "the same glyph far from the region",
        &simple_ink_page(b"BT /F1 12 Tf 300 600 Td (O) Tj ET\n", &widths, &prog),
        SPEC,
    );
    // I41 (hx2): an honest glyph 1.4 em right of its origin, with an ordinary width.
    let right = fonts::Glyph {
        advance: 600,
        ink: Some([1400, 0, 1900, 700]),
        header: None,
    };
    leak(
        "hx2: the ink 1.4 em right of the origin",
        &simple_ink_page(
            b"BT /F1 12 Tf 55 420 Td (O) Tj ET\n",
            &[600u16; 95],
            &program(127, fonts::Glyph::BLANK, &[(79, right)]),
        ),
        SPEC,
    );
    // I41 (cf1): O with a width of 0.01 em: the cell is 0.12 points wide and ends before the
    // region, the ink is 6 points wide inside it.
    let mut narrow = vec![600u16; 95];
    narrow[79 - 32] = 10;
    leak(
        "cf1: a width of 0.01 em for a whole letter",
        &simple_ink_page(
            b"BT /F1 12 Tf 71.5 420 Td (O) Tj ET\n",
            &narrow,
            &program(127, fonts::Glyph::BLANK, &[(79, fonts::Glyph::LETTER)]),
        ),
        SPEC,
    );
}

#[test]
fn a_space_of_no_width_that_draws_a_letter_is_a_leak() {
    // I42 (zw1, zw1n): code 32 has the width 0 and draws a letter; two of them at (82, 412),
    // 24 points.
    let mut widths = vec![600u16; 95];
    widths[0] = 0;
    let prog = program(127, fonts::Glyph::BLANK, &[(32, fonts::Glyph::LETTER)]);
    let bytes = simple_ink_page(b"BT /F1 24 Tf 82 412 Td ( ) Tj ( ) Tj ET\n", &widths, &prog);
    leak("zw1: two spaces of no width", &bytes, SPEC);
    leak(
        "zw1n: the same with a text to look for",
        &bytes,
        SPEC_NEEDLE,
    );
    clean(
        "the same far from the region",
        &simple_ink_page(
            b"BT /F1 24 Tf 300 600 Td ( ) Tj ( ) Tj ET\n",
            &widths,
            &prog,
        ),
        SPEC,
    );
}

fn t3_font(enc: &str) -> Vec<(u32, Bytes)> {
    let font = format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /A 64 0 R /B 65 0 R >> /Encoding << /Type /Encoding {enc} >> \
         /FirstChar 65 /LastChar 66 /Widths [500 500] /Resources << >> >>"
    );
    vec![
        (6, font.into_bytes()),
        (
            64,
            stream_obj("", b"500 0 d0 0 0 1 rg 3000 8500 3000 3000 re f", false),
        ),
        (65, stream_obj("", b"500 0 d0", false)),
    ]
}

#[test]
fn a_type3_code_must_be_named_by_differences() {
    let shown = |enc: &str, code: &str| {
        with_objs(
            format!("BT /F2 12 Tf 40 300 Td ({code}) Tj ET\n").as_bytes(),
            t3_font(enc),
        )
    };
    // The control: code 66 is named by /Differences and its procedure paints nothing, so nothing
    // is drawn under the region; code 65, named too, paints a square into it.
    clean(
        "a named code that paints nothing",
        &with_objs(
            b"BT /F2 12 Tf 80 420 Td (B) Tj ET\n",
            t3_font("/Differences [65 /A /B]"),
        ),
        SPEC,
    );
    leak(
        "a named code that paints into the region",
        &shown("/Differences [65 /A /B]", "A"),
        SPEC,
    );
    // Poppler names code 65 A through the standard encoding, and runs a procedure that paints a
    // square into the region.
    never_clean(
        "a code named by the standard encoding",
        &shown("/Differences [66 /B]", "A"),
        SPEC,
        "not named by /Differences",
    );
    never_clean(
        "a code named by the base encoding",
        &shown("/BaseEncoding /WinAnsiEncoding /Differences [66 /B]", "A"),
        SPEC,
        "not named by /Differences",
    );
    // A matrix that turns the glyphs, and widths that do not fit the codes.
    let edit = |from: &str, to: &str| {
        with_objs(
            b"BT /F2 12 Tf 40 300 Td (B) Tj ET\n",
            t3_font("/Differences [66 /B]")
                .into_iter()
                .map(|(n, b)| {
                    if n == 6 {
                        let s = String::from_utf8(b).unwrap();
                        (n, s.replace(from, to).into_bytes())
                    } else {
                        (n, b)
                    }
                })
                .collect(),
        )
    };
    never_clean(
        "a turned font matrix",
        &edit("[0.001 0 0 0.001 0 0]", "[0 0.001 -0.001 0 0 0]"),
        SPEC,
        "turns, skews or collapses",
    );
    never_clean(
        "widths that are too few",
        &edit("[500 500]", "[500]"),
        SPEC,
        "/Widths has 1 entries",
    );
}

// ---------------------------------------------------------------------------------------------
// Writing mode and character maps.

#[test]
fn vertical_writing_is_judged_by_its_ink() {
    let fx = Fx::new(b"");
    let text = |at: &str| format!("BT /F2 12 Tf {at} Td {} Tj ET\n", fx.show("Ola"));
    let cmap_program = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        /CMapName /Custom-Vert def /CMapType 1 def /WMode 1 def 1 begincodespacerange <0000> <FFFF> \
        endcodespacerange 1 begincidrange <0000> <FFFF> 0 endcidrange endcmap end end";
    let page_with = |encoding: &str, at: &str, cmap_dict: Option<&str>| {
        let mut fx = Fx::new(&[BENIGN, text(at).as_bytes(), BOX].concat());
        fx.program = Some(program(400, fonts::Glyph::LETTER, &[]));
        fx.extra.insert(
            6,
            format!(
                "<< /Type /Font /Subtype /Type0 /BaseFont /DejaVuSans /Encoding {encoding} \
                 /DescendantFonts [7 0 R] /ToUnicode 8 0 R >>"
            )
            .into_bytes(),
        );
        if let Some(d) = cmap_dict {
            fx.extra.insert(10, stream_obj(d, cmap_program, false));
        }
        fx.build()
    };
    // Vertical text under the box: the renderers draw it down the page from (97, 440).
    for (what, enc, dict) in [
        ("Identity-V", "/Identity-V", None),
        (
            "a character map that says WMode 1 in its program only",
            "10 0 R",
            Some("/Type /CMap /CMapName /Custom-Vert"),
        ),
        (
            "a character map that says WMode 1 in its dictionary",
            "10 0 R",
            Some("/Type /CMap /CMapName /Custom-Vert /WMode 1"),
        ),
    ] {
        leak(what, &page_with(enc, "97 440", dict), SPEC);
        clean(
            &format!("{what}, far from the region"),
            &page_with(enc, "400 700", dict),
            SPEC,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Annotations with the NoRotate flag on a page that is turned: refused near a region (exit 2).

fn norotate(rotate: i32, rect: &str, flags: u32, with_box: bool) -> Bytes {
    let mut fx = Fx::new(BENIGN);
    fx.page_extra.push_str(&format!(
        " /Rotate {rotate} /Annots [{}]",
        if with_box { "44 0 R 42 0 R" } else { "44 0 R" }
    ));
    fx.extra.insert(
        44,
        format!("<< /Type /Annot /Subtype /Stamp /Rect [{rect}] /F {flags} /AP << /N 45 0 R >> >>")
            .into_bytes(),
    );
    fx.extra.insert(
        45,
        stream_obj(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
            b"q 1 0 0 1 -72 -400 cm 0 0 1 rg 75 405 m 90 440 l 100 410 l 115 445 l 118 405 l f Q",
            true,
        ),
    );
    fx.extra.insert(
        42,
        b"<< /Type /Annot /Subtype /Square /Rect [72 400 122 450] /F 4 /AP << /N 43 0 R >> >>"
            .to_vec(),
    );
    fx.extra.insert(
        43,
        stream_obj(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
            b"0 g 0 0 50 50 re f",
            true,
        ),
    );
    fx.build()
}

#[test]
fn a_norotate_annotation_on_a_turned_page_near_a_region_is_could_not_check() {
    for rot in [90, 270] {
        for (where_, rect) in [
            ("below", "72 350 122 400"),
            ("left", "22 400 72 450"),
            ("above", "72 450 122 500"),
            ("right", "122 400 172 450"),
        ] {
            let bytes = norotate(rot, rect, 20, true);
            let r = cli(&bytes, Some(SPEC), &[], &[]);
            // The ruling: exit 2, never a pass. (A renderer may also draw the stamp turned back
            // into the region, which is a leak as well.)
            assert!(r.code == 1 || r.code == 2, "{where_} {rot}\n{}", r.out);
            assert!(
                r.problems().iter().any(|p| p.contains("NoRotate")),
                "{where_} {rot}\n{}",
                r.out
            );
        }
    }
    // Far from every region the annotation is no business of it; and a page that is not turned,
    // and an annotation without the flag, are placed as before.
    clean(
        "far from the region",
        &norotate(90, "400 600 450 650", 20, true),
        SPEC,
    );
    clean(
        "a page that is not turned",
        &norotate(0, "400 600 450 650", 20, true),
        SPEC,
    );
    leak(
        "a stamp over the region, no flag, on a page that is turned",
        &norotate(90, "72 400 122 450", 4, true),
        SPEC,
    );
}

// ---------------------------------------------------------------------------------------------
// Strokes are drawn as the renderers draw them.

#[test]
fn a_stroke_is_judged_by_where_its_ink_reaches() {
    // Five sharp joins 40 points below the region, 4 points wide. With a miter limit of 100 the
    // spikes reach up to 120 points and end inside the region; with 10 they stay below it.
    let spikes: String = [
        (78.0, 1.0),
        (88.0, 1.5),
        (98.0, 2.5),
        (108.0, 1.2),
        (118.0, 2.0),
    ]
    .iter()
    .map(|(x, d)| format!("{} 300 m {} 360 l {} 300 l S\n", x - d, x, x + d))
    .collect();
    let stroke = |setup: &str| {
        page(
            format!("q 0 0 1 RG 4 w {setup} 0 j\n{spikes}Q\n").as_bytes(),
            |_| {},
        )
    };
    leak("a miter limit of 100", &stroke("100 M"), SPEC);
    clean("the miter limit 10", &stroke("10 M"), SPEC);
    clean("the default miter limit", &stroke(""), SPEC);
    // A dash puts ink where the pattern says.
    let dashed = |path: &str| {
        page(
            format!("q 0 0 1 RG 3 w [6 6] 0 d {path} S Q\n").as_bytes(),
            |_| {},
        )
    };
    leak(
        "a dashed rectangle in the region",
        &dashed("80 405 30 30 re"),
        SPEC,
    );
    clean(
        "a dashed path with joins far away",
        &dashed("300 300 m 330 300 l 330 330 l"),
        SPEC,
    );
}

#[test]
fn more_than_two_rules_across_a_region_are_a_picture() {
    // m30 (bc1): fourteen rules of 0.5 to 2 points across the region, under the box: a barcode.
    let rules = |n: usize| {
        let mut c = String::from("0 G\n");
        for i in 0..n {
            let w = 0.5 + (i % 4) as f64 * 0.5;
            c.push_str(&format!(
                "{w} w 60 {} m 140 {} l S\n",
                403 + i * 3,
                403 + i * 3
            ));
        }
        page(c.as_bytes(), |_| {})
    };
    leak("bc1: fourteen rules", &rules(14), SPEC);
    leak("three rules", &rules(3), SPEC);
    // A table line and an underline carry nothing.
    clean("two rules", &rules(2), SPEC);
}

// ---------------------------------------------------------------------------------------------
// A word redaction that takes the word out is clean; one that leaves ink in the region is not.

const FONT_SIZE: f64 = 11.0;

fn helv(c: char) -> f64 {
    redaction_verify::stdfonts::for_name("Helvetica")
        .unwrap()
        .width(u32::from(c), false)
        .unwrap()
        * FONT_SIZE
}

/// The line `before word after` in Helvetica at 11 points. `keep_last` keeps the last letter of the
/// word. The rest of the line is written where it was, and the box covers the region: the word box
/// (3 points below the baseline to 9 above), larger by `margin` on every side.
fn word_redaction(
    before: &str,
    word: &str,
    after: &str,
    margin: f64,
    keep_last: bool,
    spec_text: bool,
) -> (Bytes, String) {
    let (x0, y) = (72.0, 500.0);
    let word_from = x0 + before.chars().map(helv).sum::<f64>();
    let word_to = word_from + word.chars().map(helv).sum::<f64>();
    let region = [
        word_from - margin,
        y - 3.0 - margin,
        word_to + margin,
        y + 9.0 + margin,
    ];
    let mut content = format!("BT /F1 {FONT_SIZE} Tf 1 0 0 1 {x0:.4} {y} Tm ({before}) Tj ET\n");
    if keep_last {
        let last = word.chars().last().unwrap();
        let at = word_to - helv(last);
        content.push_str(&format!(
            "BT /F1 {FONT_SIZE} Tf 1 0 0 1 {at:.4} {y} Tm ({last}) Tj ET\n"
        ));
    }
    content.push_str(&format!(
        "BT /F1 {FONT_SIZE} Tf 1 0 0 1 {word_to:.4} {y} Tm ({after}) Tj ET\n"
    ));
    content.push_str(&format!(
        "0 0 0 rg {:.4} {:.4} {:.4} {:.4} re f\n",
        region[0],
        region[1],
        region[2] - region[0],
        region[3] - region[1]
    ));
    let text = if spec_text {
        format!(
            r#""text":["{}"],"#,
            word.trim_matches(|c| c == ' ' || c == ',')
        )
    } else {
        String::new()
    };
    let spec = format!(
        r##"{{{text}"regions":[{{"page":1,"rect":[{:.4},{:.4},{:.4},{:.4}],"fill":"#000000"}}]}}"##,
        region[0], region[1], region[2], region[3]
    );
    let mut fx = Fx::new(&[BENIGN, content.as_bytes()].concat());
    fx.compress = true;
    (fx.build(), spec)
}

#[test]
fn a_word_redaction_that_takes_the_word_out_is_clean() {
    let cases = [
        ("Contact: Ola ", "Nordmann,", " Storgata 1"),
        ("Mail til ", "Nordmann", " i dag"),
        ("Navn: ", "Kari", ""),
        ("Konto 1234 ", "5678", " 90"),
        ("Totalt ", "Tilsammen", ", mer"),
    ];
    for (before, word, after) in cases {
        for spec_text in [true, false] {
            for margin in [0.0, 1.0] {
                // The glyphs of the word are gone and the neighbours stay where they were: their
                // ink does not reach into the region, the spaces next to the word draw nothing.
                let (bytes, spec) = word_redaction(before, word, after, margin, false, spec_text);
                clean(
                    &format!("{before}|{word}|{after}: the word out, margin {margin}"),
                    &bytes,
                    &spec,
                );
            }
            // A letter of the word left under the box.
            let (bytes, spec) = word_redaction(before, word, after, 1.0, true, spec_text);
            let r = cli(&bytes, Some(&spec), &[], &[]);
            assert_eq!(
                r.code, 1,
                "{before}|{word}|{after}: a letter kept\n{}",
                r.out
            );
        }
    }
}
