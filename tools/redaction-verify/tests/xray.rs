//! The x-ray render of round 7 and the rulings that came with it: what the x-ray copy draws (forms
//! without the clip of their box, every appearance, Type 3 glyphs without their glyph box), the
//! images that it leaves out and that must then be covered sample by sample, the two renderers and
//! what each of them decides (Poppler and the verifier's own code are the judge, PDFium a veto),
//! and the refusals that stay (shadings of other types, NoRotate). Each fixture fails the behaviour
//! that came before the fix it tests, unless the test says that it pins a ruling.

mod common;

use common::hard_cases::*;
use common::*;

const SIG: &[u8] = b"0 0 1 rg 75 405 m 90 440 l 100 410 l 115 445 l 118 405 l f\n";
const BOX: &[u8] = b"0 0 0 rg 72 400 50 50 re f\n";
const SPEC: &str = r##"{"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#000000"}]}"##;
const WHITE: &str = r##"{"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#FFFFFF"}]}"##;
const XRAY: &str = "x-ray render: ";

#[track_caller]
fn leak(name: &str, bytes: &[u8], spec: &str, msg: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert_eq!(r.code, 1, "{name}: not a leak\n{}", r.out);
    assert!(r.out.contains(msg), "{name}: no \"{msg}\"\n{}", r.out);
}

#[track_caller]
fn clean(name: &str, bytes: &[u8], spec: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert_eq!(r.code, 0, "{name}: not clean\n{}", r.out);
}

#[track_caller]
fn could_not_check(name: &str, bytes: &[u8], spec: &str, msg: &str) {
    let r = cli(bytes, Some(spec), &[], &[]);
    assert_eq!(r.code, 2, "{name}: not could-not-check\n{}", r.out);
    assert!(!r.out.contains("LEAK"), "{name}\n{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains(msg)),
        "{name}: no problem with \"{msg}\"\n{}",
        r.out
    );
}

/// The page with the benign text, this content and the box, and these objects and resources.
fn page(content: &[u8], resources: &str, objs: &[(u32, Bytes)]) -> Bytes {
    let mut fx = Fx::new(&[BENIGN, content, BOX].concat());
    fx.resources_extra.push_str(resources);
    for (n, b) in objs {
        fx.extra.insert(*n, b.clone());
    }
    fx.build()
}

fn form(bbox: &str, content: &[u8]) -> Bytes {
    stream_obj(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [{bbox}] /Resources << /Font << /F1 5 0 R >> >>"
        ),
        content,
        false,
    )
}

// ---------------------------------------------------------------------------------------------
// The box of a form clips nothing in the x-ray copy.

#[test]
fn what_the_box_of_a_form_clips_away_is_drawn_in_the_x_ray_copy() {
    // A form whose box is far from the region and whose content draws the signature, and text,
    // inside the region: a viewer shows nothing of it, the bytes are in the file, and pdftotext
    // reads the text.
    for (what, content) in [
        ("a signature", SIG.to_vec()),
        (
            "text",
            b"BT /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET\n".to_vec(),
        ),
    ] {
        leak(
            &format!("{what} that the box of a form clips away"),
            &page(
                b"q /Fm1 Do Q\n",
                " /XObject << /Fm1 31 0 R >>",
                &[(31, form("300 300 400 400", &content))],
            ),
            SPEC,
            XRAY,
        );
        // The same content inside the box of the form, the box far from the region: clean.
        clean(
            &format!("{what} inside the box of a form, far away"),
            &page(
                b"q 1 0 0 1 300 0 cm /Fm1 Do Q\n",
                " /XObject << /Fm1 31 0 R >>",
                &[(31, form("0 300 300 500", &content))],
            ),
            SPEC,
        );
    }
    // A form drawn with a matrix that shrinks it a hundred times: its box is widened in its own
    // space, wherever the page is.
    leak(
        "a form drawn a hundred times smaller",
        &page(
            b"q 0.01 0 0 0.01 0 0 cm /Fm1 Do Q\n",
            " /XObject << /Fm1 31 0 R >>",
            &[(
                31,
                form("0 0 10 10", b"0 0 1 rg 8000 41000 2000 2000 re f\n"),
            )],
        ),
        SPEC,
        XRAY,
    );
}

/// A stamp at `rect` whose appearance (object 45) has the box `bbox` and this content.
fn stamp(rect: &str, bbox: &str, content: &[u8], also_drawn: bool) -> Bytes {
    let mut fx = Fx::new(
        &[
            BENIGN,
            if also_drawn {
                b"q /Ap Do Q\n".as_slice()
            } else {
                b""
            },
            BOX,
        ]
        .concat(),
    );
    fx.page_extra.push_str(" /Annots [44 0 R]");
    if also_drawn {
        fx.resources_extra.push_str(" /XObject << /Ap 45 0 R >>");
    }
    fx.extra.insert(
        44,
        format!("<< /Type /Annot /Subtype /Stamp /Rect [{rect}] /F 4 /AP << /N 45 0 R >> >>")
            .into_bytes(),
    );
    fx.extra.insert(45, form(bbox, content));
    fx.build()
}

#[test]
fn what_the_box_of_an_appearance_clips_away_is_drawn_in_the_x_ray_copy() {
    // The stamp is 10 points at (72, 400); its appearance has the box 0 0 10 10 and paints a
    // square from 20 to 45 in its own space, which the box clips away: on the page that square is
    // at 92 to 117, 420 to 445, inside the region.
    let square = b"0 0 1 rg 20 20 25 25 re f\n";
    leak(
        "an appearance that paints outside its box",
        &stamp("72 400 82 410", "0 0 10 10", square, false),
        SPEC,
        XRAY,
    );
    // An appearance stream without /Subtype /Form is not walked, and the x-ray copy cannot copy
    // it: never clean.
    let bare = {
        let mut fx = Fx::new(&[BENIGN, BOX].concat());
        fx.page_extra.push_str(" /Annots [44 0 R]");
        fx.extra.insert(
            44,
            b"<< /Type /Annot /Subtype /Stamp /Rect [72 400 82 410] /F 4 /AP << /N 45 0 R >> >>"
                .to_vec(),
        );
        fx.extra
            .insert(45, stream_obj("/BBox [0 0 10 10]", square, false));
        fx.build()
    };
    could_not_check(
        "an appearance with no subtype",
        &bare,
        SPEC,
        "neither an image nor a form",
    );
    clean(
        "an appearance that paints inside its box, far away",
        &stamp(
            "300 300 310 310",
            "0 0 10 10",
            b"0 0 1 rg 2 2 5 5 re f\n",
            false,
        ),
        SPEC,
    );
    // The same stream is an appearance far away and a form of the page as well: drawn with Do
    // from the page (at the origin of the page), what its box clips is inside the region.
    leak(
        "a stream that is an appearance and a form of the page",
        &stamp(
            "300 300 310 310",
            "0 0 10 10",
            b"0 0 1 rg 80 410 30 30 re f\n",
            true,
        ),
        SPEC,
        XRAY,
    );
}

// ---------------------------------------------------------------------------------------------
// Images: the x-ray copy draws none, so every one under a region is compared sample by sample,
// with its masks, or the check is "could not check".

fn rgb(w: usize, h: usize, px: &[u8]) -> Bytes {
    Fx::image(w, h, 3, px)
}

#[test]
fn every_sample_that_the_region_covers_is_compared_also_one_that_it_covers_in_part() {
    // A picture of 2 x 2 samples, four colours, 100 points wide: the region [72 400 122 450]
    // takes a part of each of the four samples and holds none of them whole. Before, no sample
    // was compared and the box decided; now all four are, and they differ.
    let px = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0];
    leak(
        "four samples, each partly under the box",
        &page(
            b"q 100 0 0 100 47 375 cm /Im1 Do Q\n",
            " /XObject << /Im1 16 0 R >>",
            &[(16, rgb(2, 2, &px))],
        ),
        SPEC,
        "inside a redaction region is not blank",
    );
    // The same picture blanked to one colour is clean.
    clean(
        "four samples of one colour",
        &page(
            b"q 100 0 0 100 47 375 cm /Im1 Do Q\n",
            " /XObject << /Im1 16 0 R >>",
            &[(16, rgb(2, 2, &[0u8; 12]))],
        ),
        SPEC,
    );
    // A sample that the region touches only within the edge that the render leaves out (half a
    // point) is not under it.
    clean(
        "a sample next to the region, within half a point",
        &page(
            b"q 100 0 0 100 72 400 cm /Im1 Do Q q 1 0 0 1 0 0 cm 0.4 0 0 100 71.7 400 cm /Im2 Do Q\n",
            " /XObject << /Im1 16 0 R /Im2 17 0 R >>",
            &[
                (16, rgb(1, 1, &[0, 0, 0])),
                (17, rgb(1, 2, &[255, 0, 0, 0, 255, 0])),
            ],
        ),
        SPEC,
    );
}

#[test]
fn an_image_drawn_with_a_matrix_that_collapses_it_is_could_not_check() {
    could_not_check(
        "an image with a singular matrix over the region",
        &page(
            b"q 50 50 50 50 72 400 cm /Im1 Do Q\n",
            " /XObject << /Im1 16 0 R >>",
            &[(16, rgb(1, 1, &[0, 0, 255]))],
        ),
        SPEC,
        "collapses it",
    );
}

#[test]
fn a_secret_only_in_the_alpha_mask_is_a_leak() {
    // The colour samples are all black (blanked), the soft mask keeps the shape of the secret,
    // and the box covers the region: only the mask holds it.
    let mask: Vec<u8> = (0..64u32)
        .map(|i| if (i / 8 + i % 8) % 3 == 0 { 255 } else { 0 })
        .collect();
    let image = stream_obj(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB \
         /BitsPerComponent 8 /SMask 18 0 R",
        &[0u8; 8 * 8 * 3],
        true,
    );
    let bytes = |m: &[u8]| {
        page(
            b"q 50 0 0 50 72 400 cm /Im1 Do Q\n",
            " /XObject << /Im1 16 0 R >>",
            &[(16, image.clone()), (18, Fx::image(8, 8, 1, m))],
        )
    };
    leak(
        "the secret in the soft mask",
        &bytes(&mask),
        SPEC,
        "its soft mask",
    );
    clean("a soft mask of one value", &bytes(&[255u8; 64]), SPEC);
    // A stencil mask (/Mask) that holds the shape.
    let stencil = stream_obj(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ImageMask true /BitsPerComponent 1",
        &[0xAA, 0x55, 0xF0, 0x0F, 0xAA, 0x55, 0xF0, 0x0F],
        true,
    );
    let masked = stream_obj(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB \
         /BitsPerComponent 8 /Mask 18 0 R",
        &[0u8; 8 * 8 * 3],
        true,
    );
    leak(
        "the secret in a stencil mask",
        &page(
            b"q 50 0 0 50 72 400 cm /Im1 Do Q\n",
            " /XObject << /Im1 16 0 R >>",
            &[(16, masked), (18, stencil)],
        ),
        SPEC,
        "its mask",
    );
}

#[test]
fn an_inline_image_is_covered_sample_by_sample_or_could_not_check() {
    // Under the box, an inline image that is not blank is a leak (the x-ray copy draws no image).
    leak(
        "an inline image under the box",
        &page(
            b"q 50 0 0 50 72 400 cm BI /W 2 /H 1 /BPC 8 /CS /G ID \x00\xff EI Q\n",
            "",
            &[],
        ),
        SPEC,
        "inside a redaction region is not blank",
    );
    clean(
        "an inline image of one value under the box",
        &page(
            b"q 50 0 0 50 72 400 cm BI /W 2 /H 1 /BPC 8 /CS /G ID \x00\x00 EI Q\n",
            "",
            &[],
        ),
        SPEC,
    );
    // A filter, or a mask that this check does not read: not covered.
    could_not_check(
        "an inline image with a filter",
        &page(
            b"q 50 0 0 50 72 400 cm BI /W 2 /H 1 /BPC 8 /CS /G /F /AHx ID 00ff> EI Q\n",
            "",
            &[],
        ),
        SPEC,
        "an inline image with a filter",
    );
    could_not_check(
        "an inline image with a colour key mask",
        &page(
            b"q 50 0 0 50 72 400 cm BI /W 2 /H 1 /BPC 8 /CS /G /Mask [0 0] ID \x00\x00 EI Q\n",
            "",
            &[],
        ),
        SPEC,
        "an inline image with a mask",
    );
}

/// A tiling pattern (object `n`) with this content and resources.
fn pattern(content: &[u8], resources: &str) -> Bytes {
    stream_obj(
        &format!(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
             /XStep 10 /YStep 10 /Resources << {resources} >>"
        ),
        content,
        false,
    )
}

#[test]
fn an_image_in_a_tiling_pattern_is_could_not_check() {
    // The pattern is painted far from the region, and the image in it is not placed, so it is not
    // covered by the sample check: "could not check", wherever the image is drawn.
    let paint = b"q /Pattern cs /P1 scn 300 300 10 10 re f Q\n";
    let image = (16, rgb(1, 1, &[0, 0, 255]));
    let res = " /Pattern << /P1 19 0 R >>";
    for (what, objs) in [
        (
            "an image in the pattern",
            vec![
                (
                    19,
                    pattern(
                        b"q 10 0 0 10 0 0 cm /Im1 Do Q",
                        "/XObject << /Im1 16 0 R >>",
                    ),
                ),
                image.clone(),
            ],
        ),
        (
            "an image in a pattern that the pattern paints with",
            vec![
                (
                    19,
                    pattern(
                        b"/Pattern cs /P2 scn 0 0 10 10 re f",
                        "/Pattern << /P2 20 0 R >>",
                    ),
                ),
                (
                    20,
                    pattern(
                        b"q 10 0 0 10 0 0 cm /Im1 Do Q",
                        "/XObject << /Im1 16 0 R >>",
                    ),
                ),
                image.clone(),
            ],
        ),
        (
            "an image in a glyph of a Type 3 font in the pattern",
            vec![
                (
                    19,
                    pattern(b"BT /T3 10 Tf 0 0 Td (A) Tj ET", "/Font << /T3 21 0 R >>"),
                ),
                (
                    21,
                    b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                      /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /A 22 0 R >> \
                      /Encoding << /Type /Encoding /Differences [65 /A] >> /FirstChar 65 \
                      /LastChar 65 /Widths [1000] /Resources << /XObject << /Im1 16 0 R >> >> >>"
                        .to_vec(),
                ),
                (
                    22,
                    stream_obj("", b"1000 0 d0 q 1000 0 0 1000 0 0 cm /Im1 Do Q", false),
                ),
                image.clone(),
            ],
        ),
        (
            "an inline image in the pattern",
            vec![(
                19,
                pattern(
                    b"q 10 0 0 10 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID \x00 EI Q",
                    "",
                ),
            )],
        ),
    ] {
        could_not_check(what, &page(paint, res, &objs), SPEC, "tiling pattern");
    }
    // A pattern with no image is drawn as the fill it is: far from the region, clean.
    clean(
        "a pattern with no image, far away",
        &page(paint, res, &[(19, pattern(b"0 0 5 5 re f", ""))]),
        SPEC,
    );
}

// ---------------------------------------------------------------------------------------------
// Rulings that the tests pin.

/// A check box with the states `/On` (the signature) and `/Off` (nothing), `/AS /Off`, and this
/// appearance dictionary (the ap2 and ap3 cases of re-review 4).
fn check_box(ap: &str) -> Bytes {
    let mut fx = Fx::new(BENIGN);
    fx.page_extra.push_str(" /Annots [44 0 R]");
    fx.catalog_extra.push_str(" /AcroForm 48 0 R");
    fx.extra.insert(
        44,
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Rect [72 400 122 450] /P 3 0 R \
             /F 4 /AS /Off /AP {ap} >>"
        )
        .into_bytes(),
    );
    // The signature state, when the appearance names it (an object that nothing uses is outside
    // the canonical profile).
    if ap.contains("46 0 R") {
        fx.extra.insert(
            46,
            stream_obj(
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
                &[b"q 1 0 0 1 -72 -400 cm ".as_slice(), SIG, b"Q"].concat(),
                true,
            ),
        );
    }
    fx.extra.insert(
        47,
        stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 50 50]", b"", true),
    );
    fx.extra.insert(48, b"<< /Fields [44 0 R] >>".to_vec());
    fx.build()
}

#[test]
fn a_state_that_is_not_shown_now_is_a_leak() {
    // Ruling ap2 and ap3: a state that a viewer draws on a click, a toggle or in another reader
    // holds the signature; the bytes are in the file. Exit 1. (This pins the ruling: the walk and
    // the x-ray copy draw every state.)
    leak(
        "ap2: /N with /On and /Off, /AS /Off",
        &check_box("<< /N << /On 46 0 R /Off 47 0 R >> >>"),
        WHITE,
        XRAY,
    );
    leak(
        "ap3: /N a stream, /D with /On and /Off",
        &check_box("<< /N 47 0 R /D << /On 46 0 R /Off 47 0 R >> >>"),
        WHITE,
        XRAY,
    );
    clean(
        "every state empty",
        &check_box("<< /N << /On 47 0 R /Off 47 0 R >> >>"),
        WHITE,
    );
}

#[test]
fn the_appearance_that_a_viewer_picks_decides_whether_it_draws_from_the_entries() {
    // I43 (fta2, wdg1): /AS names a state that /N does not have. Poppler has no normal appearance,
    // and draws the annotation from its entries: the text of /Contents, the value of the field.
    // The box is in the content of the page.
    let annotated = |annot: &str, form: bool| {
        let mut fx = Fx::new(&[BENIGN, b"0 g 72 400 50 50 re f\n".as_slice()].concat());
        fx.page_extra.push_str(" /Annots [44 0 R]");
        if form {
            fx.catalog_extra.push_str(" /AcroForm 48 0 R");
            fx.extra
                .insert(48, b"<< /Fields [44 0 R] /DA (/Helv 9 Tf 0 g) >>".to_vec());
        }
        fx.extra.insert(44, annot.as_bytes().to_vec());
        fx.extra.insert(
            45,
            stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 50 50]", b"", true),
        );
        fx.build()
    };
    leak(
        "fta2: a free text whose /AS names no state",
        &annotated(
            "<< /Type /Annot /Subtype /FreeText /Rect [72 400 122 450] /F 4 /Contents (Ola Nordmann) \
             /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 45 0 R >> >> /AS /On >>",
            false,
        ),
        SPEC,
        "text of a FreeText annotation",
    );
    leak(
        "wdg1: a text field whose /AS names no state",
        &annotated(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (n) /V (Ola Nordmann) /Rect [72 400 122 450] \
             /F 4 /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 45 0 R >> >> /AS /On >>",
            true,
        ),
        SPEC,
        "text of a Widget annotation",
    );
    // /AS names the empty state that /N has: nothing is drawn, and the text of /Contents is still
    // shown by a viewer on a hover (re-review 7, I47).
    leak(
        "a free text whose /AS names its empty state",
        &annotated(
            "<< /Type /Annot /Subtype /FreeText /Rect [72 400 122 450] /F 4 /Contents (Ola Nordmann) \
             /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 45 0 R >> >> /AS /Off >>",
            false,
        ),
        SPEC,
        "text of an annotation over a redaction region",
    );
    // The same with no text in its entries: nothing is shown, but only an empty widget may lie
    // over a region (re-review 8, I51), so it is not judged.
    let r = cli(
        &annotated(
            "<< /Type /Annot /Subtype /FreeText /Rect [72 400 122 450] /F 4 \
             /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 45 0 R >> >> /AS /Off >>",
            false,
        ),
        Some(SPEC),
        &[],
        &[],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("only a widget with no text and no action may lie over a region")),
        "{}",
        r.out
    );
    // An empty widget over the region is the one annotation that may lie there: clean.
    clean(
        "an empty text field whose /AS names its empty state",
        &annotated(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /Rect [72 400 122 450] \
             /F 4 /DA (/Helv 9 Tf 0 g) /AP << /N << /Off 45 0 R >> >> /AS /Off >>",
            true,
        ),
        SPEC,
    );
}

#[test]
fn a_shading_of_another_type_than_2_or_3_that_reaches_a_region_is_could_not_check() {
    // Ruling: exit 2 (the x-ray copy can make only the types 2 and 3 black). This pins it.
    let shading = |kind: u32| {
        let dict = match kind {
            1 => "/ShadingType 1 /ColorSpace /DeviceGray /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>".to_owned(),
            _ => "/ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 100 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>".to_owned(),
        };
        page(
            b"q 72 400 50 50 re W n /Sh1 sh Q\n",
            &format!(" /Shading << /Sh1 << {dict} >> >>"),
            &[],
        )
    };
    could_not_check(
        "a function shading",
        &shading(1),
        SPEC,
        "only the types 2 and 3",
    );
    leak("an axial shading", &shading(2), SPEC, XRAY);
}

#[test]
fn a_region_is_not_judged_without_the_images_layer() {
    // V1: exit 0 needs every layer, the x-ray render among them. A spec with a region and a run
    // without the images layer has not checked the region.
    let bytes = page(SIG, "", &[]);
    let spec =
        r##"{"text":["Zyxwv"],"regions":[{"page":1,"rect":[72,400,122,450],"fill":"#000000"}]}"##;
    let r = cli(&bytes, Some(spec), &["--skip", "images"], &[]);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems()
            .iter()
            .any(|p| p.contains("images layer was not selected")),
        "{}",
        r.out
    );
}

// ---------------------------------------------------------------------------------------------
// V1: Poppler and the verifier's own code are the judge, PDFium is a veto.

#[test]
fn without_pdfium_there_is_no_clean_result() {
    let bytes = page(b"", "", &[]);
    clean("the control, with PDFium", &bytes, SPEC);
    let dir = Dir::new();
    let empty = dir.0.path().to_string_lossy().into_owned();
    let r = cli(&bytes, Some(SPEC), &["--pdfium-dir", &empty], &[]);
    assert_eq!(r.code, 2, "no library\n{}", r.out);
    assert!(r.out.contains("PDFium"), "{}", r.out);
    let r = cli(
        &bytes,
        Some(SPEC),
        &[],
        &[(
            "VERIFIER_PDFIUM_HELPER",
            "/nonexistent/redaction-verify-pdfium",
        )],
    );
    assert_eq!(r.code, 2, "no helper\n{}", r.out);
    assert!(r.out.contains("redaction-verify-pdfium"), "{}", r.out);
}

#[cfg(unix)]
mod renderers {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// An executable shell script in `dir`.
    fn script(dir: &Dir, name: &str, body: &str) -> String {
        let p = dir.put(name, format!("#!/bin/sh\n{body}\n").as_bytes());
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// The real helper next to the verifier.
    fn helper() -> String {
        let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_redaction-verify"));
        exe.with_file_name("redaction-verify-pdfium")
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn a_leak_that_only_pdfium_draws_is_a_leak() {
        // pdftoppm draws the x-ray copy as a blank page of the same size; PDFium draws it as it is.
        let dir = Dir::new();
        let blank = dir.put("blank.pdf", &Fx::new(b"").build());
        let wrapper = script(
            &dir,
            "pdftoppm",
            &format!(
                "for a; do shift; case \"$a\" in *xray.pdf) a={};; esac; set -- \"$@\" \"$a\"; done
exec pdftoppm \"$@\"",
                blank.display()
            ),
        );
        let bytes = page(SIG, "", &[]);
        let r = cli(&bytes, Some(SPEC), &[], &[("PDFTOPPM", &wrapper)]);
        assert_eq!(r.code, 1, "{}", r.out);
        assert!(r.out.contains("drawn by PDFium"), "{}", r.out);
        assert!(!r.out.contains("region 1, drawn by pdftoppm"), "{}", r.out);
    }

    #[test]
    fn a_clean_pdfium_render_never_stands_in_for_poppler() {
        // pdftoppm fails on the x-ray copy and works on the file: PDFium alone finds nothing, and
        // the result is "could not check".
        let dir = Dir::new();
        let wrapper = script(
            &dir,
            "pdftoppm",
            "for a in \"$@\"; do case \"$a\" in *xray.pdf) echo 'Syntax Error: made to fail' >&2; exit 1;; esac; done\nexec pdftoppm \"$@\"",
        );
        let bytes = page(b"", "", &[]);
        let r = cli(&bytes, Some(SPEC), &[], &[("PDFTOPPM", &wrapper)]);
        assert_eq!(r.code, 2, "{}", r.out);
        assert!(
            r.problems()
                .iter()
                .any(|p| p.contains("x-ray render by pdftoppm")),
            "{}",
            r.out
        );
    }

    #[test]
    fn text_positions_that_cannot_be_read_are_could_not_check() {
        // pdftotext -bbox gives no page, a word without a box, or fails: never clean.
        let bytes = page(b"", "", &[]);
        for (what, body) in [
            ("no page", "echo \"<html></html>\""),
            (
                "a word without a box",
                "echo \"<page width=\\\"612\\\" height=\\\"792\\\"><word xMin=\\\"1\\\">x</word>\"",
            ),
            (
                "a failure",
                "echo \"Syntax Error: made to fail\" >&2; exit 1",
            ),
        ] {
            let dir = Dir::new();
            let wrapper = script(
                &dir,
                "pdftotext",
                &format!(
                    "case \" $* \" in *\" -bbox \"*) {body};; *) exec pdftotext \"$@\";; esac"
                ),
            );
            let r = cli(&bytes, Some(SPEC), &[], &[("PDFTOTEXT", &wrapper)]);
            assert_eq!(
                r.code, 2,
                "{what}
{}",
                r.out
            );
            assert!(
                r.problems()
                    .iter()
                    .any(|p| p.contains("text positions in the regions were not read")),
                "{what}
{}",
                r.out
            );
        }
    }

    #[test]
    fn the_pdfium_helper_is_held_to_its_size_and_its_time() {
        let dir = Dir::new();
        let bytes = page(b"", "", &[]);
        // A helper that draws a page of another size.
        let small = script(
            &dir,
            "small",
            "while [ $# -gt 0 ]; do [ \"$1\" = --out ] && out=$2; shift; done\nprintf 'P6\\n2 2\\n255\\n' > \"$out\"; printf '\\377\\377\\377\\377\\377\\377\\377\\377\\377\\377\\377\\377' >> \"$out\"",
        );
        let r = cli(
            &bytes,
            Some(SPEC),
            &[],
            &[("VERIFIER_PDFIUM_HELPER", &small)],
        );
        assert_eq!(r.code, 2, "{}", r.out);
        assert!(r.out.contains("not the same size"), "{}", r.out);
        // A helper that fails.
        let fails = script(&dir, "fails", "echo broken >&2; exit 3");
        let r = cli(
            &bytes,
            Some(SPEC),
            &[],
            &[("VERIFIER_PDFIUM_HELPER", &fails)],
        );
        assert_eq!(r.code, 2, "{}", r.out);
        assert!(r.out.contains("the PDFium helper failed"), "{}", r.out);
        // A helper that hangs is killed at the time limit of a tool.
        let hangs = script(&dir, "hangs", "sleep 30");
        let r = cli(
            &bytes,
            Some(SPEC),
            &["--tool-timeout", "2"],
            &[("VERIFIER_PDFIUM_HELPER", &hangs)],
        );
        assert_eq!(r.code, 2, "{}", r.out);
        assert!(r.out.contains("took longer than"), "{}", r.out);
        // The real helper draws the page.
        let r = cli(
            &bytes,
            Some(SPEC),
            &[],
            &[("VERIFIER_PDFIUM_HELPER", &helper())],
        );
        assert_eq!(r.code, 0, "{}", r.out);
    }
}

// ---------------------------------------------------------------------------------------------
// Ruling: text that a reader can copy inside a region is a leak, whether or not it draws ink.

const TEXT: &str = "text inside a redaction region";

#[test]
fn text_that_a_reader_can_copy_inside_a_region_is_a_leak_ink_or_not() {
    let ola = b"BT /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET\n";
    // Invisible text (render mode 3) under the box.
    leak(
        "render mode 3",
        &page(
            b"BT 3 Tr /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET\n",
            "",
            &[],
        ),
        SPEC,
        TEXT,
    );
    // White text on a white page, no box.
    leak(
        "white on white",
        &{
            let mut fx = Fx::new(&[BENIGN, b"1 g ".as_slice(), ola].concat());
            fx.compress = true;
            fx.build()
        },
        WHITE,
        TEXT,
    );
    // A font whose glyphs have empty outlines: no ink at all, the x-ray render sees nothing.
    let cid = Fx::new(b"").show("Ola Nordmann");
    let inkless = {
        let mut fx = Fx::new(
            &[
                BENIGN,
                format!("BT /F2 12 Tf 80 420 Td {cid} Tj ET\n").as_bytes(),
                BOX,
            ]
            .concat(),
        );
        fx.program = Some(fonts::cid_program());
        fx.build()
    };
    let r = cli(&inkless, Some(SPEC), &[], &[]);
    assert_eq!(r.code, 1, "empty glyphs\n{}", r.out);
    assert!(r.out.contains(TEXT), "{}", r.out);
    assert!(!r.out.contains(XRAY), "no ink is drawn\n{}", r.out);
    // Text that the box of a form clips away, inside the region.
    leak(
        "text clipped by the box of a form",
        &page(
            b"q /Fm1 Do Q\n",
            " /XObject << /Fm1 31 0 R >>",
            &[(31, form("300 300 400 400", ola))],
        ),
        SPEC,
        TEXT,
    );
    // The same on a page that is turned: the positions follow the turn.
    for rotate in [90, 180, 270] {
        let turned = |content: &[u8]| {
            let mut fx = Fx::new(&[BENIGN, content, BOX].concat());
            fx.page_extra.push_str(&format!(" /Rotate {rotate}"));
            fx.build()
        };
        leak(
            &format!("invisible text on a page turned by {rotate}"),
            &turned(b"BT 3 Tr /F1 12 Tf 80 420 Td (Ola Nordmann) Tj ET\n"),
            SPEC,
            TEXT,
        );
        clean(
            &format!("invisible text elsewhere on a page turned by {rotate}"),
            &turned(b"BT 3 Tr /F1 12 Tf 300 600 Td (Ola Nordmann) Tj ET\n"),
            SPEC,
        );
    }
    // A clean redaction of the word: the neighbours end and start outside the region.
    clean(
        "the word taken out, the neighbours kept",
        &{
            let mut fx = Fx::new(
                &[
                    BENIGN,
                    b"BT /F1 12 Tf 1.968 420 Td (Contact: Ola ) Tj ET BT /F1 12 Tf 126 420 Td (Storgata) Tj ET\n"
                        .as_slice(),
                    BOX,
                ]
                .concat(),
            );
            fx.compress = true;
            fx.build()
        },
        SPEC,
    );
}
