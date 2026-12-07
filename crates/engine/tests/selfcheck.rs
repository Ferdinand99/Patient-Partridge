//! The self-check through the engine's request (`Redact(Check)`), with the layer that reads the
//! file through PDFium: page text, the text of annotations and fields, and the regions. One test
//! for each way the check finds something or gives up; the needles never come back out.

mod common;

use common::{ask, engine, open, save_all};
use partridge_protocol::{
    CheckRegion, CheckSpec, Needle, NeedleKind, Place, RedactRequest, RedactResponse, Request,
    RequestBody, Response, ResponseBody, ScrubSet, Unchecked, Verdict,
};
use partridge_testkit::redact::{corpus_cases, own_cases, Case};

fn case(name: &str) -> Case {
    corpus_cases()
        .into_iter()
        .chain(own_cases())
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no case {name}"))
}

/// The check of a file as the engine writes it: the file is saved once through the engine (the full
/// rewrite of every save), and that copy is checked, as a save that redacted is. Only such a file
/// is inside the canonical profile, which the check holds every file to.
fn check(bytes: &[u8], spec: CheckSpec) -> Verdict {
    let saved = {
        let mut guard = engine();
        let engine = &mut guard.0;
        let first = open(engine, bytes, None).expect("the file opens");
        let saved = save_all(engine, first);
        let _ = ask(engine, RequestBody::Close { doc: first });
        saved
    };
    check_as_is(&saved, spec)
}

/// The check of the bytes as they are (most files built by hand are outside the profile).
fn check_as_is(bytes: &[u8], spec: CheckSpec) -> Verdict {
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = open(engine, bytes, None).expect("the file opens");
    let body = ask(
        engine,
        RequestBody::Redact(RedactRequest::Check { doc, spec }),
    );
    let _ = ask(engine, RequestBody::Close { doc });
    match body {
        ResponseBody::Redact(RedactResponse::Checked(v)) => v,
        other => panic!("unexpected answer {other:?}"),
    }
}

fn places(v: &Verdict) -> Vec<Place> {
    match v {
        Verdict::Found(f) => f.iter().map(|f| f.place).collect(),
        _ => Vec::new(),
    }
}

fn found_in(name: &str, place: Place) {
    let c = case(name);
    let v = check(&c.pdf, c.marks.check_spec());
    assert!(places(&v).contains(&place), "{name}: {v:?}");
}

// ---- needles through PDFium ---------------------------------------------------------------------

#[test]
fn the_text_of_a_page_is_read_through_its_fonts() {
    // Two-byte glyph codes with a ToUnicode map: no byte of the file holds the letters in order.
    let c = case("text-glyph-codes.compressed");
    let v = check(
        &c.pdf,
        CheckSpec {
            needles: c.marks.check_spec().needles,
            ..CheckSpec::default()
        },
    );
    // PDFium reads it as page text (the reading through fonts of the structure layer finds it too).
    assert!(places(&v).contains(&Place::PageText), "{v:?}");
}

#[test]
fn the_contents_of_an_annotation_are_read() {
    found_in("annot-note-popup.compressed", Place::Annotation);
}

#[test]
fn the_value_of_a_field_is_read() {
    found_in("field-text.compressed", Place::FormField);
}

// ---- regions ----------------------------------------------------------------------------------------

#[test]
fn a_character_in_a_region_is_found() {
    found_in("text-run.plain", Place::RegionText);
    // Invisible text draws nothing, and is still there.
    found_in("text-ocr-invisible.plain", Place::RegionText);
}

#[test]
fn an_annotation_over_a_region_is_found() {
    found_in("annot-freetext.plain", Place::RegionAnnotation);
}

#[test]
fn an_image_sample_under_a_region_is_found() {
    found_in("image-two-colours.plain", Place::RegionImage);
}

#[test]
fn a_page_that_does_not_show_the_fill_is_found() {
    // A blank corner under a black region: nothing is in it, and nothing covers it either.
    let c = case("own-simple");
    let mut spec = c.marks.check_spec();
    spec.needles.clear();
    assert_eq!(check(&c.pdf, spec.clone()), Verdict::Clean);
    spec.regions[0].fill = [0, 0, 0];
    assert_eq!(places(&check(&c.pdf, spec)), vec![Place::RegionNotCovered]);
}

#[test]
fn a_region_on_a_page_the_file_does_not_have_could_not_be_checked() {
    let c = case("own-simple");
    let mut spec = c.marks.check_spec();
    spec.needles.clear();
    spec.regions[0].page = 99;
    assert_eq!(
        check(&c.pdf, spec),
        Verdict::CouldNotCheck(Unchecked::Region)
    );
}

/// A page of 200 by 200 points with `content`, its resources and more objects from number 5.
fn page(content: &str, resources: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    page_with("", "", content, resources, extra)
}

/// As [`page`], with more keys in the catalog and in the page.
fn page_with(
    catalog: &str,
    page: &str,
    content: &str,
    resources: &str,
    extra: &[Vec<u8>],
) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << {resources} >> /Contents 4 0 R {page} >>"
        )
        .into_bytes(),
        stream("", content.as_bytes()),
    ];
    objects.extend_from_slice(extra);
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

fn region_spec() -> CheckSpec {
    CheckSpec {
        regions: vec![CheckRegion {
            page: 0,
            rect: [50.0, 50.0, 100.0, 100.0],
            fill: [0, 0, 0],
        }],
        ..CheckSpec::default()
    }
}

const BOX: &str = "0 0 0 rg 50 50 50 50 re f";

#[test]
fn the_box_alone_is_clean() {
    assert_eq!(check(&page(BOX, "", &[]), region_spec()), Verdict::Clean);
    // Inside a form, too, placed by the form's matrix.
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
        b"0 0 0 rg 0 0 50 50 re f",
    );
    assert_eq!(
        check(
            &page(
                "q 1 0 0 1 50 50 cm /F0 Do Q",
                "/XObject << /F0 5 0 R >>",
                &[form]
            ),
            region_spec()
        ),
        Verdict::Clean
    );
}

#[test]
fn a_drawing_under_the_box_is_found() {
    // A triangle (a shape that could be a letter) under the box.
    let content = format!("0 0 1 rg 60 60 m 90 60 l 75 90 l f {BOX}");
    assert_eq!(
        places(&check(&page(&content, "", &[]), region_spec())),
        vec![Place::RegionDrawing]
    );
    // Two thin rules across the region are a table, a third is a picture.
    let two = format!("0 0 1 rg 40 60 120 1 re f 40 70 120 1 re f {BOX}");
    assert_eq!(check(&page(&two, "", &[]), region_spec()), Verdict::Clean);
    let three = format!("0 0 1 rg 40 60 120 1 re f 40 70 120 1 re f 40 80 120 1 re f {BOX}");
    assert_eq!(
        places(&check(&page(&three, "", &[]), region_spec())),
        vec![Place::RegionDrawing]
    );
}

fn gray_image(samples: &[u8], extra: &str) -> Vec<u8> {
    stream(
        &format!("/Type /XObject /Subtype /Image /Width 4 /Height 4 /BitsPerComponent 8 /ColorSpace /DeviceGray{extra}"),
        samples,
    )
}

#[test]
fn an_image_under_a_region_must_be_the_fill() {
    // An image of four by four samples over the whole page: the region (50..100 of 200 points)
    // is column 1 and row 2 (rows count from the top).
    let draw = format!("q 200 0 0 200 0 0 cm /Im0 Do Q {BOX}");
    let res = "/XObject << /Im0 5 0 R >>";
    let black = [0u8; 16];
    assert_eq!(
        check(&page(&draw, res, &[gray_image(&black, "")]), region_spec()),
        Verdict::Clean
    );
    // One sample under the region that is not black.
    let mut one = black;
    one[2 * 4 + 1] = 200;
    assert_eq!(
        places(&check(
            &page(&draw, res, &[gray_image(&one, "")]),
            region_spec()
        )),
        vec![Place::RegionImage]
    );
    // A sample away from the region may be anything.
    let mut away = black;
    away[15] = 200;
    assert_eq!(
        check(&page(&draw, res, &[gray_image(&away, "")]), region_spec()),
        Verdict::Clean
    );
}

#[test]
fn an_image_with_a_mask_under_a_region_could_not_be_checked() {
    let draw = format!("q 200 0 0 200 0 0 cm /Im0 Do Q {BOX}");
    let res = "/XObject << /Im0 5 0 R >>";
    let image = gray_image(&[0u8; 16], " /SMask 6 0 R");
    let mask = gray_image(&[255u8; 16], "");
    assert_eq!(
        check(&page(&draw, res, &[image, mask]), region_spec()),
        Verdict::CouldNotCheck(Unchecked::Image)
    );
}

// ---- the request ------------------------------------------------------------------------------------

#[test]
fn a_needle_never_comes_back_out() {
    // Found, could not check, and a refused request: none of the answers holds a needle in any of
    // its encodings, and neither does their `Debug` form.
    let secret = "Ola Nordmann";
    let forms: Vec<Vec<u8>> = vec![
        secret.as_bytes().to_vec(),
        secret
            .encode_utf16()
            .flat_map(|u| u.to_be_bytes())
            .collect(),
        secret
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect(),
    ];
    let spec = || CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, secret)],
        scrub: ScrubSet::SCRUBBED,
        ..CheckSpec::default()
    };
    let c = case("doc-info.plain");
    let mut answers = Vec::new();
    {
        let mut guard = engine();
        let engine = &mut guard.0;
        let doc = open(engine, &c.pdf, None).unwrap();
        answers.push(ask(
            engine,
            RequestBody::Redact(RedactRequest::Check { doc, spec: spec() }),
        ));
        // A document that is not open.
        answers.push(ask(
            engine,
            RequestBody::Redact(RedactRequest::Check {
                doc: doc + 50,
                spec: spec(),
            }),
        ));
        let _ = ask(engine, RequestBody::Close { doc });
        let doc = open(engine, &partridge_testkit::encrypted_pdf("", 1), Some("")).unwrap();
        answers.push(ask(
            engine,
            RequestBody::Redact(RedactRequest::Check { doc, spec: spec() }),
        ));
        let _ = ask(engine, RequestBody::Close { doc });
    }
    assert!(matches!(
        answers[0],
        ResponseBody::Redact(RedactResponse::Checked(Verdict::Found(_)))
    ));
    assert!(matches!(answers[1], ResponseBody::Error { .. }));
    assert!(matches!(
        answers[2],
        ResponseBody::Redact(RedactResponse::Checked(Verdict::CouldNotCheck(_)))
    ));
    for body in answers {
        let bytes = Response {
            id: 1,
            body: body.clone(),
        }
        .encode();
        let shown = format!("{body:?}").into_bytes();
        for form in &forms {
            for hay in [&bytes, &shown] {
                assert!(
                    !hay.windows(form.len()).any(|w| w == form.as_slice()),
                    "a needle came back in {body:?}"
                );
            }
        }
    }
    // The request itself never shows its needle.
    let request = Request {
        id: 1,
        body: RequestBody::Redact(RedactRequest::Check {
            doc: 1,
            spec: spec(),
        }),
    };
    assert!(!format!("{request:?}").contains(secret));
}

#[test]
fn the_check_reads_the_file_and_not_the_changes() {
    // The engine checks the bytes of the file it was given (it pins them), so a check of a file
    // that holds the needle finds it whatever the document became since.
    let c = case("text-run.compressed");
    let v = check(&c.pdf, c.marks.check_spec());
    assert!(matches!(v, Verdict::Found(_)), "{v:?}");
    let mut guard = engine();
    let engine = &mut guard.0;
    let doc = open(engine, &c.pdf, None).unwrap();
    let _ = ask(
        engine,
        RequestBody::Redact(RedactRequest::Check {
            doc,
            spec: c.marks.check_spec(),
        }),
    );
    assert_eq!(
        ask(engine, RequestBody::PinState { doc }),
        ResponseBody::PinState { pinned: true }
    );
    let _ = ask(engine, RequestBody::Close { doc });
}

#[test]
fn every_hiding_place_of_the_corpus_is_seen_in_its_input() {
    // The inputs hold their secrets (that is what they are for): the check must never call one
    // clean. The few whose secret only a region marks are seen by the regions.
    let mut clean = Vec::new();
    for c in corpus_cases() {
        if c.name == "encrypted.plain" || c.name.starts_with("linearized") {
            continue;
        }
        let v = check_as_is(&c.pdf, c.marks.check_spec());
        if v.is_clean() {
            clean.push(c.name.clone());
        }
    }
    assert!(clean.is_empty(), "called clean: {clean:?}");
}

#[test]
fn a_drawing_inside_a_form_under_the_box_is_found() {
    // The form is placed by its matrix; the triangle inside it lies under the region.
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100]",
        b"0 0 1 rg 10 10 m 40 10 l 25 40 l f",
    );
    let content = format!("q 1 0 0 1 50 50 cm /F0 Do Q {BOX}");
    assert_eq!(
        places(&check(
            &page(&content, "/XObject << /F0 5 0 R >>", &[form]),
            region_spec()
        )),
        vec![Place::RegionDrawing]
    );
}

/// The contents of one annotation, or the value of one field, as PDFium reads them, with the
/// needle in that key alone (and as a string the structure layer finds as well, which counts as a
/// place of its own).
fn needle_in_annotation(annotation: &str) -> Verdict {
    let file = page_with(
        "/AcroForm << /Fields [5 0 R] >>",
        "/Annots [5 0 R]",
        "",
        "",
        &[annotation.as_bytes().to_vec()],
    );
    check(
        &file,
        CheckSpec {
            needles: vec![Needle::text(NeedleKind::Text, "Ola Nordmann")],
            ..CheckSpec::default()
        },
    )
}

#[test]
fn the_contents_of_one_annotation_are_read_by_pdfium() {
    let v = needle_in_annotation(
        "<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Contents (Ola Nordmann) >>",
    );
    assert!(places(&v).contains(&Place::Annotation), "{v:?}");
}

#[test]
fn the_value_of_one_field_is_read_by_pdfium() {
    let v = needle_in_annotation(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [10 10 90 30] /V (Ola Nordmann) >>",
    );
    assert!(places(&v).contains(&Place::FormField), "{v:?}");
}

// ---- the page text over breaks, accents and right-to-left text ---------------------------------

/// A file of one page for each of `contents`, all with Helvetica as /F1.
fn pages(contents: &[&str]) -> Vec<u8> {
    let n = contents.len();
    let font = 3 + 2 * n;
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")).into_bytes(),
    ];
    for (i, content) in contents.iter().enumerate() {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {} 0 R >>",
                4 + 2 * i
            )
            .into_bytes(),
        );
        objects.push(stream("", content.as_bytes()));
    }
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn needle(t: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, t)],
        ..CheckSpec::default()
    }
}

#[test]
fn a_name_over_a_page_break_is_found_in_the_page_text() {
    // PDFium gives the text of each page on its own: the end of one page is joined with the start
    // of the next.
    let file = pages(&[
        "BT /F1 12 Tf 72 700 Td (This is a story about a man said to be) Tj 0 -14 Td (named Ola) Tj ET",
        "BT /F1 12 Tf 72 700 Td (Nordmann, who went home after) Tj 0 -14 Td (the long day.) Tj ET",
    ]);
    let v = check(&file, needle("Ola Nordmann"));
    assert!(places(&v).contains(&Place::PageText), "{v:?}");
    // Not the other way round, and not two names that are not there.
    let v = check(&file, needle("Nordmann Ola"));
    assert!(!places(&v).contains(&Place::PageText), "{v:?}");
}

#[test]
fn a_name_over_two_rows_of_a_table_is_found_in_the_page_text() {
    // Each row of the table is one TJ whose big kern jumps to the second cell: PDFium reads the
    // rows as lines, and the cells of each line are cut where the gap is an em or more.
    let file = pages(&[
        "BT /F1 12 Tf 72 700 Td [(Navn: Ola) -16000 (Merknad: sokte om stotte)] TJ 0 -14 Td [(Nordmann) -19800 (til ombygging av huset)] TJ 0 -14 Td [(Hansen) -21000 (i fjor og fikk svar)] TJ ET",
    ]);
    for name in ["Ola Nordmann", "Ola Nordmann Hansen"] {
        let v = check(&file, needle(name));
        assert!(places(&v).contains(&Place::PageText), "{name}: {v:?}");
    }
}

#[test]
fn lines_drawn_from_the_bottom_up_are_read_from_the_top_in_the_page_text() {
    // The stream draws the lower line first: the cells of the page are read from the top, so the
    // line with "Ola" is followed by the one with "Nordmann".
    let file = pages(&[
        "BT /F1 12 Tf 72 686 Td (Nordmann went home after) Tj 0 14 Td (the story is about Ola) Tj ET",
    ]);
    let v = check(&file, needle("Ola Nordmann"));
    assert!(places(&v).contains(&Place::PageText), "{v:?}");
}

#[test]
fn accents_drawn_as_glyphs_of_their_own_are_found_in_the_page_text() {
    // A grave (U+0060) drawn after the e it sits over: PDFium gives it as a character of its own,
    // and the reading without diacritics compares the name.
    let file = pages(&["BT /F1 14 Tf 72 700 Td [(Gise) 444.5 (\\140) -111.5 (le Berg)] TJ ET"]);
    let v = check(&file, needle("Gisèle Berg"));
    assert!(places(&v).contains(&Place::PageText), "{v:?}");
}

#[test]
fn arabic_that_pdfium_does_not_reorder_is_found_in_the_page_text() {
    // Chromium's print to PDF of an Arabic sentence: PDFium puts the words in order but keeps the
    // letters of most of them as they are drawn. The page text is read with each word turned too.
    let raw = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/real-documents/producers/chromium-no-cjk.pdf"),
    )
    .unwrap();
    let v = check(&raw, needle("محمد الأحمد"));
    assert!(places(&v).contains(&Place::PageText), "{v:?}");
}
