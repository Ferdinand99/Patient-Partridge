//! Files that try to make the check see less than a reader does: images whose placements draw a
//! picture while each of them is one colour, clips and soft masks that give a shape to what is
//! painted, streams and objects that the check's own parser could read otherwise than qpdf and
//! Poppler, a page tree that qpdf repairs, old revisions, more glyphs than Poppler's text
//! extraction keeps, annotation text behind a blank appearance, and attachments that are not
//! searched. Each case is exit 1 (a leak) or exit 2 (could not check), never 0, also with
//! `--scrubbed`; the controls show what a correct redaction looks like.

mod common;

use common::hard_cases::{file, packed, stream_obj, Objs};
use common::*;

/// The region of every case, and the box that redacts it (drawn last).
const REGION: &str = "1:72,400,122,450:0:000000";
const BOX: &[u8] = b"0 g 72 400 50 50 re f\n";
/// Text and a vector signature inside the region.
const SECRET_TEXT: &[u8] = b"BT /F1 10 Tf 75 420 Td (Ola N) Tj ET\n";
const SIG: &[u8] = b"0 g 2 w 76 405 m 90 445 l 100 410 l 118 440 l S\n";
const HELV: &[u8] =
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

/// A one-page file: object 3 is the page with these resources, object 4 its content (compressed,
/// with `content_dict` in its dictionary), object 5 Helvetica, and these objects.
fn page_file(content: &[u8], res: &str, extra: &[(u32, Bytes)], content_dict: &str) -> Bytes {
    let mut o = Objs::new();
    o.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << {res} >> \
             /Contents 4 0 R >>"
        )
        .into_bytes(),
    );
    o.insert(4, stream_obj(content_dict, content, true));
    // Helvetica only where the resources name it: an object that nothing uses is outside the
    // canonical profile.
    if res.contains("5 0 R") {
        o.insert(5, HELV.to_vec());
    }
    for (n, b) in extra {
        o.insert(*n, b.clone());
    }
    file(&o)
}

fn gray_image(w: usize, h: usize, samples: &[u8]) -> Bytes {
    stream_obj(
        &format!(
            "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray \
             /BitsPerComponent 8"
        ),
        samples,
        true,
    )
}

fn run(bytes: &[u8], args: &[&str]) -> Run {
    cli(bytes, None, args, &[])
}

/// The exit status with the region, and with the region and `--scrubbed`.
fn both(bytes: &[u8]) -> (Run, Run) {
    (
        run(bytes, &["--region", REGION]),
        run(bytes, &["--scrubbed", "--region", REGION]),
    )
}

/// A leak with the region, and with `--scrubbed`, with `msg` in the report of the first.
#[track_caller]
fn leak(name: &str, bytes: &[u8], msg: &str) {
    let (r, s) = both(bytes);
    assert_eq!(r.code, 1, "{name}: not a leak\n{}", r.out);
    assert!(r.out.contains(msg), "{name}: no \"{msg}\"\n{}", r.out);
    assert_eq!(s.code, 1, "{name}, --scrubbed: not a leak\n{}", s.out);
}

/// Could not check with the region (`msg` among the problems), and never 0 with `--scrubbed`.
#[track_caller]
fn could_not_check(name: &str, bytes: &[u8], msg: &str) {
    let (r, s) = both(bytes);
    assert_eq!(r.code, 2, "{name}: not could-not-check\n{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains(msg)),
        "{name}: no problem with \"{msg}\"\n{}",
        r.out
    );
    assert_ne!(s.code, 0, "{name}, --scrubbed: clean\n{}", s.out);
}

#[track_caller]
fn clean(name: &str, bytes: &[u8]) {
    let r = run(bytes, &["--region", REGION]);
    assert_eq!(r.code, 0, "{name}: not clean\n{}", r.out);
}

const XRAY: &str = "x-ray render: ";
const TEXT: &str = "text inside a redaction region";

// ---------------------------------------------------------------------------------------------
// Images: the shape of their placements, clips and soft masks.

/// The letters O, L and A as dots: where a 1 x 1 image is drawn.
fn dots() -> Vec<(i32, i32)> {
    let glyphs = [
        ["111", "101", "101", "101", "111"],
        ["100", "100", "100", "100", "111"],
        ["111", "101", "111", "101", "101"],
    ];
    let mut out = Vec::new();
    for (gi, g) in glyphs.iter().enumerate() {
        for (r, row) in g.iter().enumerate() {
            for (c, bit) in row.bytes().enumerate() {
                if bit == b'1' {
                    out.push((76 + gi as i32 * 14 + c as i32 * 4, 440 - r as i32 * 6));
                }
            }
        }
    }
    out
}

#[test]
fn images_of_one_colour_that_draw_a_picture_by_where_they_are_placed_are_a_leak() {
    // One black 1 x 1 image drawn 40 times as dots that spell "OLA" under the box: each
    // placement is one value, and the fill colour, and the dots are the picture.
    let draw: Vec<u8> = dots()
        .iter()
        .flat_map(|(x, y)| format!("q 3 0 0 4 {x} {y} cm /Im0 Do Q\n").into_bytes())
        .collect();
    leak(
        "dots of one black image",
        &page_file(
            &[draw.as_slice(), BOX].concat(),
            "/XObject << /Im0 6 0 R >>",
            &[(6, gray_image(1, 1, &[0]))],
            "",
        ),
        XRAY,
    );
    // A picture redrawn as a mosaic of 1 x 1 images in eight grays.
    let mut tiles = Vec::new();
    for ty in 0..20 {
        for tx in 0..20 {
            let level = ((tx * 7 + ty * 3) ^ (tx * ty)) % 8;
            tiles.extend(
                format!(
                    "q 2.5 0 0 2.5 {} {} cm /G{level} Do Q\n",
                    72.0 + f64::from(tx) * 2.5,
                    400.0 + f64::from(ty) * 2.5
                )
                .into_bytes(),
            );
        }
    }
    let names: String = (0..8).map(|i| format!(" /G{i} {} 0 R", 6 + i)).collect();
    let levels: Vec<(u32, Bytes)> = (0..8u8)
        .map(|i| (6 + u32::from(i), gray_image(1, 1, &[i * 32])))
        .collect();
    leak(
        "a mosaic of 1 x 1 images",
        &page_file(
            &[tiles.as_slice(), BOX].concat(),
            &format!("/XObject <<{names} >>"),
            &levels,
            "",
        ),
        XRAY,
    );
}

#[test]
fn an_image_of_one_colour_painted_through_a_clip_is_a_leak() {
    let im = |w: usize, h: usize| (6, gray_image(w, h, &vec![0u8; w * h]));
    // A clip in the shape of a signature.
    let clip = b"76 405 m 90 445 l 92 445 l 100 414 l 116 440 l 118 440 l 101 408 l 99 408 l \
                 91 440 l 78 405 l h W n\n";
    leak(
        "a uniform image through a signature clip",
        &page_file(
            &[
                b"q ".as_slice(),
                clip,
                b"50 0 0 50 72 400 cm /Im0 Do Q\n",
                BOX,
            ]
            .concat(),
            "/XObject << /Im0 6 0 R >>",
            &[im(1, 1)],
            "",
        ),
        XRAY,
    );
    // A bar code of eleven bars.
    let bars: String = (0..11)
        .map(|i| format!("{} 402 {} 46 re ", 74 + 4 * i, 1 + i % 3))
        .collect();
    leak(
        "a uniform image through a bar code clip",
        &page_file(
            &[
                b"q ".as_slice(),
                bars.as_bytes(),
                b"W n 50 0 0 50 72 400 cm /Im0 Do Q\n",
                BOX,
            ]
            .concat(),
            "/XObject << /Im0 6 0 R >>",
            &[im(8, 8)],
            "",
        ),
        XRAY,
    );
}

#[test]
fn an_image_of_one_colour_painted_through_a_soft_mask_is_a_leak() {
    let group = |dict: &str, content: &[u8]| stream_obj(dict, content, false);
    let gs = |kind: &str| {
        format!("<< /Type /ExtGState /SMask << /Type /Mask /S /{kind} /G 8 0 R >> >>").into_bytes()
    };
    let res = "/Font << /F1 5 0 R >> /XObject << /Im0 6 0 R >> /ExtGState << /GS1 7 0 R >>";
    let content = [b"q /GS1 gs 50 0 0 50 72 400 cm /Im0 Do Q\n".as_slice(), BOX].concat();
    // A luminosity mask that holds text and the signature: the text can be copied, too.
    let with_text = page_file(
        &content,
        res,
        &[
            (6, gray_image(1, 1, &[0])),
            (7, gs("Luminosity")),
            (
                8,
                group(
                    "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S /Transparency \
                     /CS /DeviceGray >> /Resources << /Font << /F1 5 0 R >> >>",
                    b"0 g 0 0 612 792 re f 1 g BT /F1 10 Tf 75 420 Td (Ola N) Tj ET 1 G 3 w \
                      76 405 m 90 445 l 100 410 l 118 440 l S\n",
                ),
            ),
        ],
        "",
    );
    leak("a soft mask with text and a signature", &with_text, TEXT);
    leak("a soft mask with text and a signature", &with_text, XRAY);
    // Only the signature, in a luminosity mask and in an alpha mask.
    leak(
        "a luminosity mask with a signature",
        &page_file(
            &content,
            res,
            &[
                (6, gray_image(1, 1, &[0])),
                (7, gs("Luminosity")),
                (
                    8,
                    group(
                        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S \
                         /Transparency /CS /DeviceGray >>",
                        b"0 g 0 0 612 792 re f 1 G 3 w 76 405 m 90 445 l 100 410 l 118 440 l S\n",
                    ),
                ),
            ],
            "",
        ),
        XRAY,
    );
    leak(
        "an alpha mask with a signature",
        &page_file(
            &content,
            res,
            &[
                (6, gray_image(1, 1, &[0])),
                (7, gs("Alpha")),
                (
                    8,
                    group(
                        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Group << /S \
                         /Transparency >>",
                        b"0 G 3 w 76 405 m 90 445 l 100 410 l 118 440 l S\n",
                    ),
                ),
            ],
            "",
        ),
        XRAY,
    );
}

#[test]
fn image_samples_under_a_region_must_have_the_fill_colour() {
    // An image that holds the region, one value under it, but not the fill: before, one value
    // was enough.
    let mut samples = vec![200u8; 16 * 16];
    for (i, s) in samples.iter_mut().enumerate() {
        if i % 16 >= 8 {
            *s = 30;
        }
    }
    let draw = b"q 100 0 0 100 72 400 cm /Im0 Do Q\n";
    let r = run(
        &page_file(
            &[draw.as_slice(), BOX].concat(),
            "/XObject << /Im0 6 0 R >>",
            &[(6, gray_image(16, 16, &samples))],
            "",
        ),
        &["--region", "1:72,400,110,450:0:000000"],
    );
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("do not have the fill colour"), "{}", r.out);
    // The engine's redaction: the samples under the region (and a point around it) are the fill;
    // the image holds the region and the rest of the picture is kept. Clean.
    let mut blanked = vec![0u8; 16 * 16];
    for row in 0..16usize {
        for col in 0..16usize {
            // Columns of 6.25 points from x = 72; rows from the top (y = 500).
            let (x0, y1) = (72.0 + col as f64 * 6.25, 500.0 - row as f64 * 6.25);
            let under = x0 < 123.0 && y1 > 399.0 && y1 - 6.25 < 451.0;
            blanked[row * 16 + col] = if under { 0 } else { (row * 16 + col) as u8 };
        }
    }
    clean(
        "a blanked image that holds the region",
        &page_file(
            &[draw.as_slice(), BOX].concat(),
            "/XObject << /Im0 6 0 R >>",
            &[(6, gray_image(16, 16, &blanked))],
            "",
        ),
    );
}

// ---------------------------------------------------------------------------------------------
// The parser of the check does not decide what the viewers see.

#[test]
fn a_stream_that_holds_the_bytes_endstream_is_read_to_its_length() {
    // `%endstream` in a comment: the stream ends where /Length says, as every reader takes it.
    leak(
        "text and a signature after %endstream",
        &page_file(
            &[b"%endstream\n".as_slice(), SECRET_TEXT, SIG, BOX].concat(),
            "/Font << /F1 5 0 R >>",
            &[],
            "",
        ),
        XRAY,
    );
    leak(
        "invisible text after %endstream",
        &page_file(
            &[
                b"%endstream\n".as_slice(),
                BOX,
                b"BT 3 Tr /F1 10 Tf 75 420 Td (Ola N) Tj ET\n",
            ]
            .concat(),
            "/Font << /F1 5 0 R >>",
            &[],
            "",
        ),
        TEXT,
    );
    leak(
        "a signature after %endstream",
        &page_file(
            &[b"%endstream\n".as_slice(), SIG, BOX].concat(),
            "",
            &[],
            "",
        ),
        XRAY,
    );
}

#[test]
fn a_stream_whose_length_does_not_end_at_endstream_is_could_not_check() {
    let mut o = Objs::new();
    o.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>".to_vec(),
    );
    let content = [b"%endstream\n".as_slice(), SIG, BOX].concat();
    let mut body = format!("<< /Length {} >>\nstream\n", content.len() - 20).into_bytes();
    body.extend_from_slice(&content);
    body.extend_from_slice(b"\nendstream");
    o.insert(4, body);
    could_not_check(
        "a /Length that ends inside the stream",
        &file(&o),
        "do not end where their /Length says",
    );
}

#[test]
fn an_object_nested_deeper_than_the_parser_reads_is_never_left_out() {
    // 45 deep: more than the limit of 40 that the parser had, and read now.
    let deep = |n: usize| format!("/Junk {}{}", "[".repeat(n), "]".repeat(n));
    leak(
        "text and a signature in a stream with a value 45 deep",
        &page_file(
            &[SECRET_TEXT, SIG, BOX].concat(),
            "/Font << /F1 5 0 R >>",
            &[],
            &deep(45),
        ),
        XRAY,
    );
    leak(
        "a signature in a stream with a value 45 deep",
        &page_file(&[SIG, BOX].concat(), "", &[], &deep(45)),
        XRAY,
    );
    // Deeper than the parser reads at all: not dropped, "could not check".
    let r = run(
        &page_file(&[SIG, BOX].concat(), "", &[], &deep(300)),
        &["--region", REGION],
    );
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(!r.problems().is_empty(), "{}", r.out);
}

#[test]
fn a_page_whose_content_is_not_a_stream_is_could_not_check() {
    let mut o = Objs::new();
    o.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [4 0 R 6 0 R] >>".to_vec(),
    );
    o.insert(4, stream_obj("", BOX, true));
    o.insert(6, b"<< /Not /AStream >>".to_vec());
    could_not_check(
        "a content entry that is a dictionary",
        &file(&o),
        "as a stream",
    );
}

/// A page tree whose kid is a `/Type /Page` with `/Kids`: Poppler shows it as the page, qpdf turns
/// it into an inner node and gives its kid. `secret_text` adds text to the page Poppler shows.
fn page_and_kids(secret_text: bool) -> Bytes {
    let secret: Vec<u8> = (0..256u32)
        .map(|i| ((i % 16) * 37 + (i / 16) * 91) as u8)
        .collect();
    let mut shown = b"q 50 0 0 50 72 400 cm /ImS Do Q ".to_vec();
    if secret_text {
        shown.extend_from_slice(SECRET_TEXT);
    }
    shown.extend_from_slice(b"q 50 0 0 50 72 400 cm /ImB Do Q\n");
    let res = "<< /Font << /F1 5 0 R >> /XObject << /ImS 8 0 R /ImB 9 0 R >> >>";
    let mut o = Objs::new();
    o.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources {res} \
             /Contents 4 0 R /Kids [6 0 R] /Count 1 >>"
        )
        .into_bytes(),
    );
    o.insert(4, stream_obj("", &shown, true));
    o.insert(5, HELV.to_vec());
    o.insert(
        6,
        format!(
            "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 612 792] /Resources {res} \
             /Contents 7 0 R >>"
        )
        .into_bytes(),
    );
    o.insert(7, stream_obj("", BOX, true));
    o.insert(8, gray_image(16, 16, &secret));
    o.insert(9, gray_image(1, 1, &[0]));
    file(&o)
}

#[test]
fn a_page_tree_that_qpdf_repairs_is_could_not_check() {
    could_not_check(
        "an image under a black image on the page that Poppler shows",
        &page_and_kids(false),
        "qpdf had to repair the file",
    );
    // With text on that page: Poppler reads it on the file as it is.
    let (r, s) = both(&page_and_kids(true));
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("read from the file"), "{}", r.out);
    assert_ne!(s.code, 0, "{}", s.out);
}

#[test]
fn a_region_in_a_file_with_more_than_one_revision_is_could_not_check() {
    for (name, first) in [
        ("text and a signature", [SECRET_TEXT, SIG, BOX].concat()),
        ("a signature", [SIG, BOX].concat()),
    ] {
        let mut pdf = Pdf::new("1.7");
        pdf.obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
        pdf.obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        pdf.obj(
            3,
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        );
        pdf.obj(4, &stream_obj("", &first, true));
        pdf.obj(5, HELV);
        pdf.xref("/Root 1 0 R");
        pdf.obj(4, &stream_obj("", BOX, true));
        pdf.xref("/Root 1 0 R");
        let bytes = pdf.finish();
        let r = run(&bytes, &["--region", REGION]);
        assert_eq!(r.code, 2, "{name}\n{}", r.out);
        assert!(
            r.problems()
                .iter()
                .any(|p| p.contains("more than one revision")),
            "{name}\n{}",
            r.out
        );
        assert_eq!(
            run(&bytes, &["--scrubbed", "--region", REGION]).code,
            1,
            "{name}"
        );
    }
}

/// A Type 3 font whose glyphs paint nothing, with this width for every code.
fn inkless_type3(width: u32) -> Bytes {
    let names = [
        (32, "space"),
        (78, "N"),
        (79, "O"),
        (97, "a"),
        (100, "d"),
        (108, "l"),
        (109, "m"),
        (110, "n"),
        (111, "o"),
        (114, "r"),
        (120, "x"),
    ];
    let diffs: String = names.iter().map(|(c, n)| format!("{c} /{n} ")).collect();
    let procs: String = names.iter().map(|(_, n)| format!("/{n} 20 0 R ")).collect();
    let widths: String = (32..123).map(|_| format!("{width} ")).collect();
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [{diffs}] >> \
         /FirstChar 32 /LastChar 122 /Widths [{widths}] /Resources << >> >>"
    )
    .into_bytes()
}

#[test]
fn more_glyphs_on_a_page_than_poppler_keeps_the_positions_of_is_could_not_check() {
    let res = "/Font << /F1 5 0 R /F2 21 0 R /F3 22 0 R >>";
    let objs = [
        (20, stream_obj("", b"500 0 d0\n", false)),
        (21, inkless_type3(500)),
        (22, inkless_type3(0)),
    ];
    let secret = b"BT /F2 5 Tf 75 420 Td (Ola Nordmann) Tj ET\n";
    let filler = [
        b"BT /F3 1 Tf 300 600 Td (".as_slice(),
        &vec![b'x'; 50_001],
        b") Tj ET\n",
    ]
    .concat();
    could_not_check(
        "50 001 tiny glyphs, then the secret in inkless glyphs",
        &page_file(&[filler.as_slice(), secret, BOX].concat(), res, &objs, ""),
        "drops such glyphs after the first 50000",
    );
    leak(
        "the secret in inkless glyphs alone",
        &page_file(&[secret.as_slice(), BOX].concat(), res, &objs, ""),
        TEXT,
    );
    // Many glyphs of a normal size are kept by Poppler, whatever their number: 60 000 letters of
    // 5 points elsewhere on the page are not a reason to refuse.
    let lines: Vec<u8> = (0..750)
        .flat_map(|i| {
            format!(
                "BT /F1 10 Tf 140 {:.1} Td ({}) Tj ET\n",
                780.0 - f64::from(i) * 0.8,
                "x".repeat(80)
            )
            .into_bytes()
        })
        .collect();
    clean(
        "60 000 glyphs of 5 points elsewhere",
        &page_file(&[lines.as_slice(), BOX].concat(), res, &objs, ""),
    );
}

// ---------------------------------------------------------------------------------------------
// Annotations and attachments.

/// A page with the box and this annotation (object 8), whose appearance (object 9) is empty.
fn annotated(annot: &str) -> Bytes {
    let mut o = Objs::new();
    o.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> \
          /Contents 4 0 R /Annots [8 0 R] >>"
            .to_vec(),
    );
    o.insert(4, stream_obj("", BOX, true));
    o.insert(5, HELV.to_vec());
    o.insert(8, annot.as_bytes().to_vec());
    o.insert(
        9,
        stream_obj(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50]",
            b"",
            false,
        ),
    );
    // The pop-up, when the annotation names it (an object that nothing uses is outside the
    // canonical profile).
    if annot.contains("/Popup 10 0 R") {
        o.insert(
            10,
            b"<< /Type /Annot /Subtype /Popup /Rect [300 300 400 400] /Parent 8 0 R >>".to_vec(),
        );
    }
    file(&o)
}

#[test]
fn the_text_of_an_annotation_over_a_region_is_a_leak_whatever_its_appearance_draws() {
    let ap = "/Rect [72 400 122 450] /F 4 /AP << /N 9 0 R >>";
    for (name, annot) in [
        ("a square with /Contents", format!("<< /Type /Annot /Subtype /Square {ap} /Contents (Ola Nordmann) >>")),
        ("a note with /Contents and /T", format!("<< /Type /Annot /Subtype /Text {ap} /Contents (Ola Nordmann) /T (Ola Nordmann) /Open true >>")),
        ("a free text with /Contents", format!("<< /Type /Annot /Subtype /FreeText {ap} /Contents (Ola Nordmann) /DA (/Helv 10 Tf 0 g) >>")),
        ("a circle with only /T", format!("<< /Type /Annot /Subtype /Circle {ap} /T (Ola Nordmann) >>")),
        ("an ink annotation with only /Subj", format!("<< /Type /Annot /Subtype /Ink {ap} /Subj (Ola Nordmann) /InkList [[80 410 90 420]] >>")),
        ("a highlight with rich text", format!("<< /Type /Annot /Subtype /Highlight {ap} /RC (<body>Ola Nordmann</body>) /QuadPoints [72 450 122 450 72 400 122 400] >>")),
        ("a stamp with a pop-up", format!("<< /Type /Annot /Subtype /Stamp {ap} /Popup 10 0 R >>")),
    ] {
        leak(name, &annotated(&annot), "text of an annotation over a redaction region");
    }
    // A square with a blank appearance and no text: no text is shown, but only an empty widget
    // may lie over a region (re-review 8, I51), so it is not judged.
    could_not_check(
        "a square with no text",
        &annotated(&format!("<< /Type /Annot /Subtype /Square {ap} >>")),
        "only a widget with no text and no action may lie over a region",
    );
    // The same square far from the region: clean.
    clean(
        "a square with no text far from the region",
        &annotated(
            "<< /Type /Annot /Subtype /Square /Rect [300 600 350 650] /F 4 /AP << /N 9 0 R >> >>",
        ),
    );
}

/// A file with this attachment (object 7), and the box on its page.
fn with_attachment(data: &[u8], ef_extra: &str, compress: bool) -> Bytes {
    let mut o = Objs::new();
    o.insert(
        1,
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(a.pdf) 6 0 R] >> >> >>"
            .to_vec(),
    );
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 4 0 R >>"
            .to_vec(),
    );
    o.insert(4, stream_obj("", BOX, true));
    o.insert(
        6,
        b"<< /Type /Filespec /F (a.pdf) /UF (a.pdf) /EF << /F 7 0 R >> >>".to_vec(),
    );
    o.insert(
        7,
        stream_obj(&format!("/Type /EmbeddedFile {ef_extra}"), data, compress),
    );
    file(&o)
}

/// A PDF whose page shows the name, in a content stream that the compressor really packs (a byte
/// search of the attachment does not see the name).
fn nested_pdf() -> Bytes {
    let mut o = Objs::new();
    o.insert(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    o.insert(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    o.insert(
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
          /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
    );
    o.insert(
        4,
        packed("", b"BT /F1 10 Tf 75 420 Td (Ola Nordmann) Tj ET\n"),
    );
    o.insert(5, HELV.to_vec());
    file(&o)
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// A zip archive with one file, deflated (as an office document holds its text).
fn zip(name: &str, data: &[u8]) -> Bytes {
    use std::io::Write;
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    let packed = e.finish().unwrap();
    let crc = crc32(data);
    let (n, p, u) = (name.len() as u16, packed.len() as u32, data.len() as u32);
    let mut out = Vec::new();
    out.extend(b"PK\x03\x04");
    out.extend(20u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(8u16.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend(crc.to_le_bytes());
    out.extend(p.to_le_bytes());
    out.extend(u.to_le_bytes());
    out.extend(n.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(name.as_bytes());
    out.extend(&packed);
    let central = out.len() as u32;
    out.extend(b"PK\x01\x02");
    out.extend(20u16.to_le_bytes());
    out.extend(20u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(8u16.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend(crc.to_le_bytes());
    out.extend(p.to_le_bytes());
    out.extend(u.to_le_bytes());
    out.extend(n.to_le_bytes());
    out.extend([0u8; 12]);
    out.extend(0u32.to_le_bytes());
    out.extend(name.as_bytes());
    let size = out.len() as u32 - central;
    out.extend(b"PK\x05\x06");
    out.extend([0u8; 4]);
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(central.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

#[test]
fn every_attached_file_is_searched_or_could_not_check() {
    let needle = ["--text", "Ola Nordmann"];
    // An attached PDF whose dictionary has the keys of an image: carved all the same.
    let r = run(
        &with_attachment(
            &nested_pdf(),
            "/Width 1 /Height 1 /BitsPerComponent 8",
            true,
        ),
        &needle,
    );
    assert_eq!(r.code, 1, "{}", r.out);
    // Nested four deep, and nine deep (past the depth that is looked into).
    let mut inner = nested_pdf();
    for _ in 0..3 {
        inner = with_attachment(&inner, "", true);
    }
    let r = run(&with_attachment(&inner, "", true), &needle);
    assert_eq!(r.code, 1, "four deep\n{}", r.out);
    for _ in 0..5 {
        inner = with_attachment(&inner, "", true);
    }
    let r = run(&with_attachment(&inner, "", true), &needle);
    assert_ne!(r.code, 0, "nine deep\n{}", r.out);
    // A zip archive (an office document) with the text deflated inside: not searched.
    let docx = with_attachment(
        &zip(
            "word/document.xml",
            "<w:t>Ola Nordmann</w:t>".repeat(3).as_bytes(),
        ),
        "",
        false,
    );
    let r = run(&docx, &needle);
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(
        r.problems().iter().any(|p| p.contains("zip archive")),
        "{}",
        r.out
    );
    // A scrub forbids attachments: the attachment is a leak of the structure layer.
    let r = run(&docx, &["--scrubbed", "--text", "Ola Nordmann"]);
    assert_eq!(r.code, 1, "{}", r.out);
    // A plain text attachment is searched as it is and holds nothing; attachments are outside
    // the canonical profile, so it is "could not check" all the same.
    let r = run(
        &with_attachment(b"notes: nothing here\n", "", true),
        &needle,
    );
    assert!(r.outside_profile_only(), "{}", r.out);
}
