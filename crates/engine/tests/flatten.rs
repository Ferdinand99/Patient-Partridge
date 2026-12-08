//! Making pages flat through the engine (PDFium in front of it, as the app has it): what was on a
//! page is in no layer of the saved file, the colours are not swapped, the page looks as it did,
//! turned and cropped pages come back where they were, a giant page is drawn at a lower
//! resolution (and one too big even at 72 dpi is refused), the boxes to burn are filled, the form
//! fields only the page showed go and the others stay, an encrypted document becomes a flat copy
//! without its password, and a result that does not pass its check changes nothing.

mod common;

use common::{ask, engine, error_code, open, open_sized, page_text, save_all, Shot};
use partridge_engine::scrub::FlatPage;
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckRegion, CheckSpec, ErrorCode, FlattenReport, FlattenSpec, Needle, NeedleKind,
    PagesRequest, RedactRequest, RedactResponse, RequestBody, ResponseBody, ScrubSet, Verdict,
    FLATTEN_DEFAULT_DPI,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};

/// A document of pages of `size` points, each with `content` and `page` added to its dictionary,
/// a Helvetica font as `/F1`, and `extra` objects from number 20 on. `catalog` is added to the
/// catalog.
fn pdf(pages: &[(&str, &str)], size: [u32; 2], catalog: &str, extra: &[(u32, O)]) -> Vec<u8> {
    pdf_with(pages, size, catalog, extra, "/Font << /F1 3 0 R >>")
}

/// As [`pdf`], with `resources` as the resources of every page.
fn pdf_with(
    pages: &[(&str, &str)],
    size: [u32; 2],
    catalog: &str,
    extra: &[(u32, O)],
    resources: &str,
) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (
            2,
            v(&format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                pages.len()
            )),
        ),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
    ];
    for (i, (content, page)) in pages.iter().enumerate() {
        let n = 4 + 2 * i as u32;
        objs.push((
            n,
            v(&format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << {resources} >> /Contents {} 0 R{page} >>",
                size[0],
                size[1],
                n + 1
            )),
        ));
        objs.push((n + 1, s("", content.as_bytes())));
    }
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

fn spec(pages: Vec<u32>) -> FlattenSpec {
    FlattenSpec {
        pages,
        dpi: FLATTEN_DEFAULT_DPI,
        gray: false,
        burn: Vec::new(),
        into_new: false,
        drop_shared: false,
    }
}

fn flatten(
    e: &mut partridge_engine::Engine,
    doc: u32,
    spec: FlattenSpec,
) -> Result<FlattenReport, ErrorCode> {
    match ask(e, RequestBody::Redact(RedactRequest::Flatten { doc, spec })) {
        ResponseBody::Redact(RedactResponse::Flattened(r)) => Ok(r),
        other => Err(error_code(other)),
    }
}

fn needles(texts: &[&str]) -> CheckSpec {
    CheckSpec {
        needles: texts
            .iter()
            .map(|t| Needle::text(NeedleKind::Text, t))
            .collect(),
        ..CheckSpec::default()
    }
}

/// How far two drawings of a page are apart: the mean difference of a channel, and the share of
/// pixels where one channel is more than 64 apart.
fn distance(a: &Shot, b: &Shot) -> (f64, f64) {
    assert_eq!(a.rgba.len(), b.rgba.len());
    let mut sum = 0u64;
    let mut far = 0usize;
    for (p, q) in a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0)
    {
        let d: Vec<u64> = (0..3).map(|i| p[i].abs_diff(q[i]) as u64).collect();
        sum += d.iter().sum::<u64>();
        if d.iter().any(|x| *x > 64) {
            far += 1;
        }
    }
    let pixels = (a.rgba.len() / 4) as f64;
    (sum as f64 / (pixels * 3.0), far as f64 / pixels)
}

const SECRET_TEXT: &str = "Zebracorn Quillfeather";
const SECRET_FIELD: &str = "Marmalade Vortex";
const SECRET_NOTE: &str = "Periwinkle Anvil";
const SECRET_LINK: &str = "https://example.org/Gooseberry";

/// A page with text, a filled text field (with its appearance), a note and a link to the secrets,
/// and a second page with a field of its own.
fn busy_document() -> Vec<u8> {
    let field_look = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
        format!("/Tx BMC BT /F1 10 Tf 2 5 Td ({SECRET_FIELD}) Tj ET EMC").as_bytes(),
    );
    let other_look = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
        b"/Tx BMC BT /F1 10 Tf 2 5 Td (Stays) Tj ET EMC",
    );
    pdf(
        &[
            (
                &format!("0 0 1 rg 20 20 100 40 re f BT /F1 18 Tf 40 300 Td ({SECRET_TEXT}) Tj ET"),
                " /Annots [20 0 R 22 0 R 23 0 R]",
            ),
            ("BT /F1 18 Tf 40 300 Td (Second page) Tj ET", " /Annots [24 0 R]"),
        ],
        [400, 400],
        " /AcroForm << /Fields [20 0 R 24 0 R] /DA (/F1 10 Tf 0 g) >>",
        &[
            (
                20,
                v(&format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V ({SECRET_FIELD}) /Rect [40 200 240 220] /P 4 0 R /AP << /N 21 0 R >> >>")),
            ),
            (21, field_look),
            (
                22,
                v(&format!("<< /Type /Annot /Subtype /Text /Rect [300 300 320 320] /Contents ({SECRET_NOTE}) >>")),
            ),
            (
                23,
                v(&format!("<< /Type /Annot /Subtype /Link /Rect [40 100 240 120] /A << /S /URI /URI ({SECRET_LINK}) >> >>")),
            ),
            (
                24,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /V (Stays) /Rect [40 200 240 220] /P 6 0 R /AP << /N 25 0 R >> >>"),
            ),
            (25, other_look),
        ],
    )
}

#[test]
fn what_was_on_a_flat_page_is_in_no_layer_of_the_file() {
    let raw = busy_document();
    let secrets = [SECRET_TEXT, SECRET_FIELD, SECRET_NOTE, "Gooseberry"];
    // The input holds every secret.
    for s in secrets {
        assert!(kit::text_in_file(&raw, s), "{s}");
    }
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let report = flatten(e, doc, spec(vec![0])).unwrap();
    assert_eq!(report.pages, 1);
    assert_eq!(report.text_pages, 1);
    assert_eq!((report.links, report.annotations, report.fields), (1, 1, 1));
    assert_eq!(report.lowered, 0);
    // The page has no text any more, the second page keeps its own.
    assert_eq!(page_text(e, doc, 0).0.trim(), "");
    assert!(page_text(e, doc, 1).0.contains("Second page"));
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    drop(guard);
    for s in secrets {
        assert!(!kit::text_in_file(&out, s), "{s} is still in the file");
    }
    // Every layer the self-check reads (bytes, streams, strings, names, fonts) is clean.
    assert_eq!(scan(&out, &needles(&secrets)), Verdict::Clean);
    // The field of the second page stays, with its value.
    assert!(kit::text_in_file(&out, "Stays"));
    assert!(kit::text_in_file(&out, "/AcroForm"));
}

/// One widget that both pages list: the flat page drew it, so it is held to the page that stays
/// (named as an annotation there), and taking the offer takes it out of the file, or both pages
/// made flat take it with them.
#[test]
fn a_widget_that_a_page_which_stays_also_lists_is_named_with_that_page() {
    let look = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
        b"/Tx BMC BT /F1 10 Tf 2 5 Td (Listed Twice) Tj ET EMC",
    );
    let raw = pdf(
        &[("", " /Annots [20 0 R]"), ("", " /Annots [20 0 R]")],
        [300, 300],
        " /AcroForm << /Fields [20 0 R] >>",
        &[
            (
                20,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (twice) /V (Listed Twice) /Rect [10 10 210 30] /AP << /N 21 0 R >> >>"),
            ),
            (21, look),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten {
            doc,
            spec: spec(vec![0]),
        }),
    ) {
        ResponseBody::Redact(RedactResponse::FlattenShared(s)) => {
            assert_eq!((s.pages, s.annotation_pages), (vec![], vec![1]));
        }
        other => panic!("{other:?}"),
    }
    // Nothing changed.
    assert!(kit::text_in_file(&save_all(e, doc), "Listed Twice"));
    // The offer: the widget goes with the flat page.
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            drop_shared: true,
            ..spec(vec![0])
        },
    )
    .unwrap();
    assert_eq!(report.pages, 1);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, "Listed Twice"));
    assert!(!String::from_utf8_lossy(&out).contains("/Widget"));
    // Or both pages flat.
    let doc = open(e, &raw, None).unwrap();
    flatten(e, doc, spec(vec![0, 1])).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, "Listed Twice"));
}

#[test]
fn a_field_shown_on_a_page_that_stays_keeps_its_value() {
    // One field with a widget on each page: making the first flat leaves it on the second.
    let look = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
        b"/Tx BMC BT /F1 10 Tf 2 5 Td (Shared Value) Tj ET EMC",
    );
    // Each widget with an appearance of its own (`second` 24), or both with the same one (23).
    let raw = |second: u32| {
        pdf(
            &[("", " /Annots [21 0 R]"), ("", " /Annots [22 0 R]")],
            [300, 300],
            " /AcroForm << /Fields [20 0 R] >>",
            &[
                (20, v("<< /FT /Tx /T (both) /V (Shared Value) /Kids [21 0 R 22 0 R] >>")),
                (
                    21,
                    v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [10 10 210 30] /P 4 0 R /AP << /N 23 0 R >> >>"),
                ),
                (
                    22,
                    v(&format!("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [10 10 210 30] /P 6 0 R /AP << /N {second} 0 R >> >>")),
                ),
                (23, look.clone()),
                (24, look.clone()),
            ],
        )
    };
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw(24), None).unwrap();
    flatten(e, doc, spec(vec![0])).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    // One appearance for both widgets: the widget that stays draws what the flat page drew, so the
    // flatten is refused and names its page (nothing changed).
    let doc = open(e, &raw(23), None).unwrap();
    match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten {
            doc,
            spec: spec(vec![0]),
        }),
    ) {
        ResponseBody::Redact(RedactResponse::FlattenShared(s)) => {
            assert_eq!((s.pages, s.annotation_pages), (vec![], vec![1]));
        }
        other => panic!("{other:?}"),
    }
    let _ = ask(e, RequestBody::Close { doc });
    drop(guard);
    assert!(kit::text_in_file(&out, "Shared Value"));
    // The widget of the flat page is gone from the field: one widget is left.
    let text = String::from_utf8_lossy(&out);
    assert_eq!(text.matches("/Widget").count(), 1, "{text}");
}

/// Two colours side by side: red on the left, blue on the right. After the flatten they are where
/// they were (a swap of red and blue would turn them round), in colour and in grey.
#[test]
fn the_colours_are_not_swapped() {
    let raw = pdf(
        &[("1 0 0 rg 0 0 150 300 re f 0 0 1 rg 150 0 150 300 re f", "")],
        [300, 300],
        "",
        &[],
    );
    for gray in [false, true] {
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        flatten(
            e,
            doc,
            FlattenSpec {
                gray,
                ..spec(vec![0])
            },
        )
        .unwrap();
        let shot = Shot::take(e, doc, 0, 300, 300);
        let _ = ask(e, RequestBody::Close { doc });
        let (left, right) = (shot.pixel(75, 150), shot.pixel(225, 150));
        if gray {
            // Red is lighter than blue in grey (0.299 against 0.114).
            assert!(left.iter().all(|c| c.abs_diff(76) <= 3), "{left:?}");
            assert!(right.iter().all(|c| c.abs_diff(29) <= 3), "{right:?}");
        } else {
            assert!(
                left[0] > 240 && left[2] < 16,
                "the left is not red: {left:?}"
            );
            assert!(
                right[2] > 240 && right[0] < 16,
                "the right is not blue: {right:?}"
            );
        }
    }
}

/// The page drawn before and after the flatten (at 72 dpi; the image is of 150 dpi) is the same
/// within a small tolerance, for a plain page, a page turned each way, and a cropped page whose box
/// does not start at zero.
#[test]
fn a_flat_page_looks_as_it_did_turned_or_cropped() {
    let content = format!(
        "0.2 0.6 0.3 rg 20 20 120 60 re f 0.9 0.5 0.1 rg 200 250 80 120 re f BT /F1 24 Tf 30 200 Td ({SECRET_TEXT}) Tj ET"
    );
    let cases = [
        "",
        " /Rotate 90",
        " /Rotate 180",
        " /Rotate 270",
        " /CropBox [15 25 285 375]",
        " /CropBox [15 25 285 375] /Rotate 90",
    ];
    for extra in cases {
        let raw = pdf(&[(&content, extra)], [300, 400], "", &[]);
        let mut guard = engine();
        let e = &mut guard.0;
        let (doc, sizes) = open_sized(e, &raw, None).unwrap();
        let (w, h) = sizes[0];
        let before = Shot::take(e, doc, 0, w, h);
        flatten(e, doc, spec(vec![0])).unwrap();
        let after = Shot::take(e, doc, 0, w, h);
        let out = save_all(e, doc);
        let _ = ask(e, RequestBody::Close { doc });
        // The saved file has the page at the size it had.
        let (doc, saved) = open_sized(e, &out, None).unwrap();
        let _ = ask(e, RequestBody::Close { doc });
        assert_eq!(saved[0], (w, h), "{extra}: the page changed its size");
        let (mean, far) = distance(&before, &after);
        assert!(mean < 4.0, "{extra}: mean difference {mean}");
        assert!(far < 0.02, "{extra}: {far} of the pixels are far apart");
        // The coloured boxes are where they were (a turned image would move them).
        assert!(before.inked([0.0, 0.0, w as f32, h as f32]) > 0);
    }
}

#[test]
fn a_giant_page_is_drawn_at_a_lower_resolution_and_one_too_big_is_refused() {
    let raw = pdf(
        &[("0 0 1 rg 100 100 2800 2800 re f", "")],
        [3000, 3000],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            dpi: 300,
            ..spec(vec![0])
        },
    )
    .unwrap();
    assert_eq!(report.lowered, 1);
    assert_eq!(report.lowest_dpi, 117);
    let _ = ask(e, RequestBody::Close { doc });
    // Too big even at 72 dpi: refused, and the page is as it was.
    let raw = pdf(
        &[(&format!("BT /F1 24 Tf 30 200 Td ({SECRET_TEXT}) Tj ET"), "")],
        [6000, 6000],
        "",
        &[],
    );
    let doc = open(e, &raw, None).unwrap();
    assert_eq!(
        flatten(e, doc, spec(vec![0])),
        Err(ErrorCode::FlattenTooLarge)
    );
    assert!(page_text(e, doc, 0).0.contains("Zebracorn"));
    let _ = ask(e, RequestBody::Close { doc });
}

/// A box to burn is filled on the image: the engine's whole check (with PDFium) with the region
/// and the needle is clean, on a plain page and on a turned one.
#[test]
fn a_burned_box_is_filled_and_the_check_with_its_region_is_clean() {
    for extra in ["", " /Rotate 90", " /CropBox [10 10 390 390] /Rotate 270"] {
        let raw = pdf(
            &[(
                &format!("BT /F1 18 Tf 40 300 Td ({SECRET_TEXT}) Tj ET BT /F1 18 Tf 40 100 Td (Keep this line) Tj ET"),
                extra,
            )],
            [400, 400],
            "",
            &[],
        );
        let region = CheckRegion {
            page: 0,
            rect: [35.0, 290.0, 300.0, 325.0],
            fill: [0, 0, 0],
        };
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        flatten(
            e,
            doc,
            FlattenSpec {
                burn: vec![region],
                ..spec(vec![0])
            },
        )
        .unwrap();
        let out = save_all(e, doc);
        let _ = ask(e, RequestBody::Close { doc });
        let doc = open(e, &out, None).unwrap();
        let check = CheckSpec {
            scrub: ScrubSet::REQUIRED,
            needles: vec![Needle::text(NeedleKind::Text, SECRET_TEXT)],
            regions: vec![region],
        };
        let verdict = ask(
            e,
            RequestBody::Redact(RedactRequest::Check { doc, spec: check }),
        );
        let _ = ask(e, RequestBody::Close { doc });
        assert_eq!(
            verdict,
            ResponseBody::Redact(RedactResponse::Checked(Verdict::Clean)),
            "{extra}"
        );
    }
}

/// A flatten whose result does not pass the check changes nothing: here the boxes to burn are left
/// unfilled (a test hook), so the self-check finds the page under the region not covered.
#[test]
fn a_result_that_does_not_pass_the_check_changes_nothing() {
    let raw = pdf(
        &[(&format!("BT /F1 18 Tf 40 300 Td ({SECRET_TEXT}) Tj ET"), "")],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    e.skip_next_burn_for_tests();
    let refused = flatten(
        e,
        doc,
        FlattenSpec {
            burn: vec![CheckRegion {
                page: 0,
                rect: [35.0, 290.0, 300.0, 325.0],
                fill: [0, 0, 0],
            }],
            ..spec(vec![0])
        },
    );
    assert_eq!(refused, Err(ErrorCode::FlattenFailed));
    assert!(page_text(e, doc, 0).0.contains("Zebracorn"));
    let _ = ask(e, RequestBody::Close { doc });
}

/// The check of the shape of a flat page refuses a file whose page holds anything but one image
/// of the size drawn.
#[test]
fn the_check_of_a_flat_page_refuses_anything_but_one_image() {
    let mut guard = engine();
    let e = &mut guard.0;
    let flat = |w: u32, h: u32| FlatPage {
        index: 0,
        width: w,
        height: h,
        gray: false,
        data: Vec::new(),
        matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };
    // A page of text.
    let text = pdf(
        &[("BT /F1 18 Tf 40 300 Td (Hello) Tj ET", "")],
        [400, 400],
        "",
        &[],
    );
    assert_eq!(
        e.check_flat_for_tests(&text, &[flat(10, 10)]),
        Err(ErrorCode::FlattenFailed)
    );
    // One image (of 2 by 1 pixels), with or without an annotation next to it.
    let with_image = |annots: &str| with_content("q 100 0 0 100 0 0 cm /Im0 Do Q", annots);
    let annotated = with_image(" /Annots [21 0 R]");
    let plain = with_image("");
    // The image and a drawing next to it.
    let drawn = with_content("q 100 0 0 100 0 0 cm /Im0 Do Q 0 0 10 10 re f", "");
    assert_eq!(
        e.check_flat_for_tests(&drawn, &[flat(2, 1)]),
        Err(ErrorCode::FlattenFailed)
    );
    fn with_content(content: &str, annots: &str) -> Vec<u8> {
        pdf_with(
            &[(content, annots)],
            [400, 400],
            "",
            &[
                (20, s("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8", &[255, 0, 0, 0, 0, 255])),
                (21, v("<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] >>")),
            ],
            "/XObject << /Im0 20 0 R >>",
        )
    }
    assert_eq!(e.check_flat_for_tests(&plain, &[flat(2, 1)]), Ok(()));
    assert_eq!(
        e.check_flat_for_tests(&plain, &[flat(3, 1)]),
        Err(ErrorCode::FlattenFailed)
    );
    assert_eq!(
        e.check_flat_for_tests(&annotated, &[flat(2, 1)]),
        Err(ErrorCode::FlattenFailed)
    );
}

/// An encrypted document is not made flat in place (the scrub cannot write it); a new document of
/// the images of its pages can be made, and has no password.
#[test]
fn an_encrypted_document_becomes_a_flat_copy_without_its_password() {
    let raw = kit::encrypted_pdf("secret", 2);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, Some("secret")).unwrap();
    match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten {
            doc,
            spec: spec(vec![0]),
        }),
    ) {
        ResponseBody::Error { code, message } => {
            assert_eq!(code, ErrorCode::ScrubEncrypted);
            assert!(message.contains("flat copy"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            into_new: true,
            drop_shared: false,
            ..spec(Vec::new())
        },
    )
    .unwrap();
    assert_eq!(report.pages, 2);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!String::from_utf8_lossy(&out).contains("/Encrypt"));
    let doc = open(e, &out, None).expect("the copy opens without a password");
    assert_eq!(page_text(e, doc, 1).0.trim(), "");
    let _ = ask(e, RequestBody::Close { doc });
}

/// After a flatten there is no step back to the page as it was (the copy would bring it back), and
/// every later save is scrubbed again.
#[test]
fn a_flatten_cannot_be_taken_back() {
    let raw = pdf(
        &[
            (&format!("BT /F1 18 Tf 40 300 Td ({SECRET_TEXT}) Tj ET"), ""),
            ("", ""),
        ],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    // A page change keeps a copy to go back to.
    let snapshot = match ask(
        e,
        RequestBody::Pages(PagesRequest::InsertBlank {
            doc,
            at: 2,
            width: 300.0,
            height: 300.0,
        }),
    ) {
        ResponseBody::Pages(partridge_protocol::PagesResponse::Changed { snapshot, .. }) => {
            snapshot
        }
        other => panic!("{other:?}"),
    };
    assert_ne!(snapshot, 0, "the change kept no copy");
    flatten(e, doc, spec(vec![0])).unwrap();
    let back = ask(
        e,
        RequestBody::Pages(PagesRequest::Restore { doc, snapshot }),
    );
    assert_eq!(error_code(back), ErrorCode::SnapshotGone);
    assert_eq!(page_text(e, doc, 0).0.trim(), "");
    let _ = ask(e, RequestBody::Close { doc });
}

#[test]
fn a_spec_that_cannot_be_used_is_refused() {
    let raw = pdf(&[("", ""), ("", "")], [300, 300], "", &[]);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    assert_eq!(
        flatten(e, doc, spec(vec![5])),
        Err(ErrorCode::PageOutOfRange)
    );
    assert_eq!(
        flatten(
            e,
            doc,
            FlattenSpec {
                dpi: 600,
                ..spec(vec![0])
            }
        ),
        Err(ErrorCode::InvalidRequest)
    );
    let _ = ask(e, RequestBody::Close { doc });
}

/// A field whose value sits on its parent, with its only widget on the page made flat: the parent
/// goes with the widget, and the value with it.
#[test]
fn a_field_shown_only_on_a_flat_page_goes_with_its_value() {
    let raw = pdf(
        &[("", " /Annots [21 0 R]"), ("", "")],
        [300, 300],
        " /AcroForm << /Fields [20 0 R] >>",
        &[
            (
                20,
                v("<< /FT /Tx /T (parent) /V (Parental Secret) /DV (Default Secret) /Kids [21 0 R] >>"),
            ),
            (
                21,
                v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [10 10 210 30] /P 4 0 R >>"),
            ),
        ],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let report = flatten(e, doc, spec(vec![0])).unwrap();
    assert_eq!(report.fields, 1);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    for s in ["Parental Secret", "Default Secret", "parent"] {
        assert!(!kit::text_in_file(&out, s), "{s} is still in the file");
    }
}

/// What a hidden layer draws on a page goes when the page is made flat (the image shows the page
/// as it is shown, without the layer), and the page is no longer named as drawing in one.
#[test]
fn what_a_hidden_layer_drew_on_a_flat_page_is_gone() {
    let raw = pdf_with(
        &[
            (
                "/OC /L1 BDC BT /F1 18 Tf 40 300 Td (HiddenLayerSecret) Tj ET EMC",
                "",
            ),
            (
                "/OC /L1 BDC BT /F1 18 Tf 40 300 Td (OtherPageLayer) Tj ET EMC",
                "",
            ),
        ],
        [400, 400],
        " /OCProperties << /OCGs [30 0 R] /D << /OFF [30 0 R] /Order [30 0 R] >> >>",
        &[(30, v("<< /Type /OCG /Name (Layer) >>"))],
        "/Font << /F1 3 0 R >> /Properties << /L1 30 0 R >>",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let report = flatten(e, doc, spec(vec![0])).unwrap();
    // The second page still draws in the hidden layer, the first does not.
    assert_eq!(report.scrub.hidden_layers, 1);
    assert_eq!(report.scrub.hidden_pages, vec![1]);
    assert_eq!(report.scrub.hidden_pages_total, 1);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, "HiddenLayerSecret"));
    assert!(kit::text_in_file(&out, "OtherPageLayer"));
}

/// The ordinary documents of the scrub's real-document gate, every page made flat and the document
/// data removed (some of them hold the same words in their title): inside the profile, and the
/// text that was on their pages gone for the scan and for the engine's whole check.
#[test]
fn ordinary_documents_made_flat_are_inside_the_profile_and_hold_no_text() {
    use partridge_pdftext::canon;
    const PRESENT: &str = "brev fra kontoret";
    let base =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real-documents");
    let mut files = Vec::new();
    for dir in [base.clone(), base.join("producers")] {
        for p in std::fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
            let p = p.path();
            if p.extension().is_some_and(|x| x == "pdf") {
                files.push(p);
            }
        }
    }
    files.sort();
    assert!(files.len() >= 30, "{} files", files.len());
    let mut wrong = Vec::new();
    let mut guard = engine();
    let e = &mut guard.0;
    for p in files {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let raw = std::fs::read(&p).unwrap();
        let (doc, sizes) = open_sized(e, &raw, None).unwrap();
        let all = (0..sizes.len() as u32).collect();
        let flat = flatten(
            e,
            doc,
            FlattenSpec {
                dpi: 100,
                ..spec(all)
            },
        );
        let out = flat.and_then(|_| {
            match ask(
                e,
                RequestBody::Redact(RedactRequest::Scrub {
                    doc,
                    set: ScrubSet::SCRUBBED.union(ScrubSet::DEFAULT),
                }),
            ) {
                ResponseBody::Redact(RedactResponse::Scrubbed(_)) => Ok(save_all(e, doc)),
                other => Err(error_code(other)),
            }
        });
        let _ = ask(e, RequestBody::Close { doc });
        let out = match out {
            Ok(out) => out,
            Err(code) => {
                wrong.push(format!("{name}: refused ({code:?})"));
                continue;
            }
        };
        let problems = canon::problems(&out);
        let gone = scan(&out, &needles(&[PRESENT]));
        let doc = open(e, &out, None).unwrap();
        let full = ask(
            e,
            RequestBody::Redact(RedactRequest::Check {
                doc,
                spec: needles(&[PRESENT]),
            }),
        );
        let _ = ask(e, RequestBody::Close { doc });
        let full_clean = full == ResponseBody::Redact(RedactResponse::Checked(Verdict::Clean));
        println!(
            "REAL FLAT {name}: profile={} scan={gone:?} full_clean={full_clean}",
            problems.len()
        );
        if !problems.is_empty() || !gone.is_clean() || !full_clean {
            wrong.push(format!(
                "{name}: profile={problems:?} scan={gone:?} full={full:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The proof matrix of the scrub with every page made flat after it: every place in every variant
/// of `partridge_testkit::scrub`, the secret of the place gone, the file inside the profile, and
/// the check of the save clean.
#[test]
fn every_place_of_the_scrub_stays_gone_when_the_pages_are_made_flat() {
    use partridge_pdftext::canon;
    use partridge_testkit::scrub::{cases, engine_variants};
    let mut wrong = Vec::new();
    let mut runs = 0;
    let mut guard = engine();
    let e = &mut guard.0;
    for c in cases() {
        let held = CheckSpec {
            scrub: c.place.union(ScrubSet::REQUIRED),
            ..CheckSpec::default()
        };
        let secret = CheckSpec {
            needles: vec![Needle::text(NeedleKind::Metadata, c.needle)],
            ..CheckSpec::default()
        };
        for (variant, bytes) in engine_variants(&c) {
            runs += 1;
            let at = format!("{} ({variant})", c.name);
            let Ok((doc, sizes)) = open_sized(e, &bytes, None) else {
                wrong.push(format!("{at}: does not open"));
                continue;
            };
            let scrubbed = ask(
                e,
                RequestBody::Redact(RedactRequest::Scrub { doc, set: c.place }),
            );
            let out = match scrubbed {
                ResponseBody::Redact(RedactResponse::Scrubbed(_)) => {
                    let all = (0..sizes.len() as u32).collect();
                    flatten(
                        e,
                        doc,
                        FlattenSpec {
                            dpi: 100,
                            ..spec(all)
                        },
                    )
                    .map(|_| save_all(e, doc))
                }
                other => Err(error_code(other)),
            };
            let _ = ask(e, RequestBody::Close { doc });
            let out = match out {
                Ok(out) => out,
                Err(code) => {
                    wrong.push(format!("{at}: refused ({code:?})"));
                    continue;
                }
            };
            let problems = canon::problems(&out);
            let gone = scan(&out, &secret);
            let save = scan(&out, &held);
            println!(
                "FLAT MATRIX {at}: profile={} secret={gone:?} save={save:?}",
                problems.len()
            );
            if !problems.is_empty() || !gone.is_clean() || !save.is_clean() {
                wrong.push(format!(
                    "{at}: profile={problems:?} secret={gone:?} save={save:?}"
                ));
            }
        }
    }
    assert!(runs >= 120, "only {runs} runs");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Resources inherited from the page tree: a form that a page made flat drew, named by the node
/// above it, goes from the file (the node loses its resources); another page that inherits them
/// gets them written onto itself and draws as before, and a page with resources of its own keeps
/// those.
#[test]
fn a_form_named_by_the_page_tree_goes_with_the_flat_page() {
    let form = |text: &str| {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >>",
            format!("BT /F1 18 Tf 40 300 Td ({text}) Tj ET").as_bytes(),
        )
    };
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (
            2,
            v("<< /Type /Pages /Kids [4 0 R 8 0 R] /Count 3 /Resources << /Font << /F1 3 0 R >> /XObject << /Fm0 20 0 R >> >> >>"),
        ),
        (
            8,
            v("<< /Type /Pages /Parent 2 0 R /Kids [6 0 R 9 0 R] /Count 2 /Resources << /Font << /F1 3 0 R >> /XObject << /Fm1 21 0 R >> >> >>"),
        ),
        (
            9,
            v("<< /Type /Page /Parent 8 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 10 0 R >>"),
        ),
        (10, s("", b"BT /F1 18 Tf 40 300 Td (Own resources) Tj ET")),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 5 0 R >>"),
        ),
        (5, s("", b"/Fm0 Do")),
        (
            6,
            v("<< /Type /Page /Parent 8 0 R /MediaBox [0 0 400 400] /Contents 7 0 R >>"),
        ),
        (7, s("", b"/Fm1 Do")),
        (20, form("InheritedFormSecret")),
        (21, form("Kept page text")),
    ];
    let raw = file(&objs, "", false, &[]);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    flatten(e, doc, spec(vec![0])).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, "InheritedFormSecret"));
    let doc = open(e, &out, None).unwrap();
    assert!(page_text(e, doc, 1).0.contains("Kept page text"));
    assert!(page_text(e, doc, 2).0.contains("Own resources"));
    let _ = ask(e, RequestBody::Close { doc });
}

/// A form left without fields goes: here PDFium adds a form of fonts alone when it draws a free
/// text comment without an appearance, and the comment goes with the flat page. A reader complains
/// of a form without fields.
#[test]
fn a_form_left_without_fields_goes() {
    let raw = pdf(
        &[("", " /Annots [20 0 R]")],
        [300, 300],
        "",
        &[(
            20,
            v("<< /Type /Annot /Subtype /FreeText /Rect [10 10 200 40] /Contents (Comment Secret) /DA (/Helv 12 Tf 0 g) >>"),
        )],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    flatten(e, doc, spec(vec![0])).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, "Comment Secret"));
    assert!(!String::from_utf8_lossy(&out).contains("/AcroForm"));
}

/// Two pages that share one dictionary of resources: a font and an image that only the page made
/// flat used go from the file (each page that stays gets its own copy of what its content names),
/// and the page that stays draws as before.
#[test]
fn what_only_a_flat_page_used_goes_also_from_shared_resources() {
    let samples = [12u8, 34, 56, 78, 90, 12];
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R >>"),
        ),
        (
            5,
            s(
                "",
                b"BT /F2 12 Tf 72 300 Td (ABCDEFGHIJ) Tj ET q 50 0 0 50 100 100 cm /Im1 Do Q",
            ),
        ),
        (
            6,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 7 0 R >>"),
        ),
        (7, s("", b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET")),
        (
            30,
            v("<< /Font << /F1 3 0 R /F2 31 0 R >> /XObject << /Im1 32 0 R >> >>"),
        ),
        (
            31,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /Differences [65 /S /e /c /r /e /t /W /o /r /d] >> >>"),
        ),
        (
            32,
            s(
                "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
                &samples,
            ),
        ),
    ];
    let raw = file(&objs, "", false, &[]);
    let hash = ring::digest::digest(&ring::digest::SHA256, &samples);
    let secrets = CheckSpec {
        needles: vec![
            Needle::text(NeedleKind::Text, "SecretWord"),
            Needle {
                kind: NeedleKind::ImageSha256,
                bytes: hash.as_ref().to_vec(),
            },
        ],
        ..CheckSpec::default()
    };
    let mut guard = engine();
    let e = &mut guard.0;
    // As it is, the file holds both.
    let doc = open(e, &raw, None).unwrap();
    let before = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(String::from_utf8_lossy(&before).contains("/Differences"));
    assert!(
        String::from_utf8_lossy(&before).contains("/Subtype /Image")
            || String::from_utf8_lossy(&before).contains("/Subtype/Image")
    );
    let doc = open(e, &raw, None).unwrap();
    flatten(e, doc, spec(vec![0])).unwrap();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert_eq!(scan(&out, &secrets), Verdict::Clean);
    // The font of the flat page (the only one with `/Differences`) is gone; the image of the flat
    // page is gone (its image is the only one).
    assert!(!String::from_utf8_lossy(&out).contains("/Differences"));
    let doc = open(e, &out, None).unwrap();
    assert!(page_text(e, doc, 1).0.contains("Kept page"));
    let _ = ask(e, RequestBody::Close { doc });
}

/// A tagged document whose page made flat has an actual text in the structure tree: the tree
/// describes that page, so it goes whole (with `/MarkInfo`), and the result says so.
#[test]
fn the_tags_of_a_flat_page_go_with_it() {
    let objs = vec![
        (
            1,
            v("<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 40 0 R /MarkInfo << /Marked true >> >>"),
        ),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (
            3,
            v("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"),
        ),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R /StructParents 0 >>"),
        ),
        (
            5,
            s("", b"/P <</MCID 0>> BDC BT /F1 12 Tf 72 300 Td (Shown) Tj ET EMC"),
        ),
        (
            6,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R /StructParents 1 >>"),
        ),
        (
            7,
            s("", b"/P <</MCID 0>> BDC BT /F1 12 Tf 72 300 Td (Second) Tj ET EMC"),
        ),
        (
            40,
            v("<< /Type /StructTreeRoot /K [41 0 R 42 0 R] /ParentTree 43 0 R >>"),
        ),
        (
            41,
            v("<< /Type /StructElem /S /P /P 40 0 R /Pg 4 0 R /K 0 /ActualText (SecretActualText) /Alt (SecretAltText) >>"),
        ),
        (
            42,
            v("<< /Type /StructElem /S /P /P 40 0 R /Pg 6 0 R /K 0 >>"),
        ),
        (43, v("<< /Nums [0 [41 0 R] 1 [42 0 R]] >>")),
    ];
    let raw = file(&objs, "", false, &[]);
    assert!(kit::text_in_file(&raw, "SecretActualText"));
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let report = flatten(e, doc, spec(vec![0])).unwrap();
    assert!(report.structure);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    for s in [
        "SecretActualText",
        "SecretAltText",
        "/StructTreeRoot",
        "/MarkInfo",
    ] {
        assert!(!kit::text_in_file(&out, s), "{s} is still in the file");
    }
    assert_eq!(
        scan(&out, &needles(&["SecretActualText", "SecretAltText"])),
        Verdict::Clean
    );
}

/// A document that the scrub of a flatten refuses for something outside its pages: the error says
/// to remove hidden data first, and after that the flatten is made.
#[test]
fn a_flatten_the_scrub_refuses_says_to_remove_hidden_data_first() {
    let case = partridge_testkit::redact::redaction_cases()
        .into_iter()
        .find(|c| c.name == "filter-parms-by-reference.plain")
        .expect("the corpus case");
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &case.pdf, None).unwrap();
    match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten {
            doc,
            spec: spec(vec![0]),
        }),
    ) {
        ResponseBody::Error { code, message } => {
            assert_eq!(code, ErrorCode::FlattenNeedsScrub);
            assert!(message.contains("remove hidden data first"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let scrubbed = ask(
        e,
        RequestBody::Redact(RedactRequest::Scrub {
            doc,
            set: ScrubSet::DEFAULT,
        }),
    );
    assert!(matches!(
        scrubbed,
        ResponseBody::Redact(RedactResponse::Scrubbed(_))
    ));
    flatten(e, doc, spec(vec![0])).unwrap();
    let _ = ask(e, RequestBody::Close { doc });
}

/// A page that stays whose content cannot be read for sure (a number a strict reader refuses):
/// what it uses of its resources is not known, so the flatten is refused and nothing changes.
#[test]
fn content_that_cannot_be_read_refuses_the_flatten() {
    let raw = pdf(
        &[
            (&format!("BT /F1 18 Tf 40 300 Td ({SECRET_TEXT}) Tj ET"), ""),
            ("BT /F1 12 Tf 72 300 Td (Odd) Tj ET 1+2 0 m", ""),
        ],
        [400, 400],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    assert_eq!(
        flatten(e, doc, spec(vec![0])),
        Err(ErrorCode::ScrubUnreadable)
    );
    assert!(page_text(e, doc, 0).0.contains("Zebracorn"));
    let _ = ask(e, RequestBody::Close { doc });
}

/// The pages are compressed as they are drawn and the memory the work takes is counted before:
/// thirty A4 pages at 300 dpi are made flat, a hundred in colour at 300 dpi would take more than a
/// flatten may (their samples alone, at worst) and are refused before anything is drawn, with
/// nothing changed.
#[test]
fn many_pages_at_300_dpi_fit_and_too_many_are_refused_before_they_are_drawn() {
    let text = format!("BT /F1 24 Tf 30 200 Td ({SECRET_TEXT}) Tj ET");
    let many = |n: usize| pdf(&vec![(text.as_str(), ""); n], [595, 842], "", &[]);
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &many(30), None).unwrap();
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            dpi: 300,
            gray: true,
            ..spec((0..30).collect())
        },
    )
    .unwrap();
    assert_eq!((report.pages, report.lowest_dpi), (30, 300));
    assert_eq!(page_text(e, doc, 29).0.trim(), "");
    let _ = ask(e, RequestBody::Close { doc });
    let doc = open(e, &many(100), None).unwrap();
    assert_eq!(
        flatten(
            e,
            doc,
            FlattenSpec {
                dpi: 300,
                ..spec((0..100).collect())
            },
        ),
        Err(ErrorCode::FlattenTooLarge)
    );
    assert!(page_text(e, doc, 0).0.contains(SECRET_TEXT));
    assert!(page_text(e, doc, 99).0.contains(SECRET_TEXT));
    // The same pages at 100 dpi fit.
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            dpi: 100,
            ..spec((0..100).collect())
        },
    )
    .unwrap();
    assert_eq!(report.pages, 100);
    let _ = ask(e, RequestBody::Close { doc });
}

/// A flat copy keeps the size of a user space unit of each page (PDFium itself ignores the key, so
/// it is read out of the document in the engine).
#[test]
fn a_flat_copy_keeps_the_user_unit_of_each_page() {
    let raw = pdf(
        &[
            ("0 0 1 rg 10 10 50 50 re f", " /UserUnit 10"),
            ("0 0 1 rg 10 10 50 50 re f", " /UserUnit 2.5"),
            ("0 0 1 rg 10 10 50 50 re f", ""),
        ],
        [100, 100],
        "",
        &[],
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, &raw, None).unwrap();
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            into_new: true,
            drop_shared: false,
            ..spec(Vec::new())
        },
    )
    .unwrap();
    assert_eq!(report.pages, 3);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    let text = String::from_utf8_lossy(&out);
    assert_eq!(text.matches("/UserUnit").count(), 2, "{text}");
    assert!(text.contains("/UserUnit 10"), "{text}");
    assert!(text.contains("/UserUnit 2.5"), "{text}");
}

/// A flat copy of a page whose `/UserUnit` is not a plain number from 0.01 to 75 000 is refused
/// (readers take such a page in sizes of their own); the limits themselves are kept.
#[test]
fn a_flat_copy_refuses_a_user_unit_outside_its_range() {
    let copy = |unit: &str| {
        let raw = pdf(
            &[("0 0 1 rg 10 10 50 50 re f", &format!(" /UserUnit {unit}"))],
            [100, 100],
            "",
            &[],
        );
        let mut guard = engine();
        let e = &mut guard.0;
        let doc = open(e, &raw, None).unwrap();
        let r = flatten(
            e,
            doc,
            FlattenSpec {
                into_new: true,
                drop_shared: false,
                ..spec(Vec::new())
            },
        )
        .map(|_| String::from_utf8_lossy(&save_all(e, doc)).into_owned());
        let _ = ask(e, RequestBody::Close { doc });
        r
    };
    for (unit, written) in [
        ("0.01", "0.01"),
        ("75000", "75000"),
        ("+4", "4"),
        (".5", "0.5"),
    ] {
        let text = copy(unit).unwrap_or_else(|c| panic!("{unit}: {c:?}"));
        assert!(
            text.contains(&format!("/UserUnit {written}")),
            "{unit}: {text}"
        );
    }
    for unit in ["0.009", "75000.5", "-3", "0", "(5)", "/Big", "100000"] {
        assert_eq!(copy(unit).err(), Some(ErrorCode::FlattenUserUnit), "{unit}");
    }
    // A number with an exponent, or `nan`, is no number of the format: PDFium reads it its own way,
    // and what it writes for it is a plain number in range or a refusal, never the token.
    for unit in ["1e5", "nan"] {
        match copy(unit) {
            Ok(text) => assert!(!text.contains(&format!("/UserUnit {unit}")), "{text}"),
            Err(code) => assert_eq!(code, ErrorCode::FlattenUserUnit),
        }
    }
}

/// Pages that stay and draw what a flat page drew refuse the flatten, named: a split spread (one
/// content stream, two crop boxes), a form a page that stays draws clipped away, and a hidden
/// annotation whose appearance is the flat page's form. Nothing changes; making those pages flat
/// too, or taking the annotation out, goes, and the file is clean.
#[test]
fn what_pages_that_stay_draw_of_a_flat_page_refuses_the_flatten_and_names_them() {
    let secret = SECRET_TEXT;
    let form = (
        31,
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
            format!("BT /F1 14 Tf 5 20 Td ({secret}) Tj ET").as_bytes(),
        ),
    );
    let with_form = "/Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >>";
    let clipped = pdf_with(
        &[
            ("q 1 0 0 1 50 200 cm /FmS Do Q", ""),
            (
                "BT /F1 12 Tf 72 300 Td (Kept) Tj ET q 0 0 0 0 re W n /FmS Do Q",
                "",
            ),
            ("BT /F1 12 Tf 72 300 Td (Third) Tj ET", ""),
        ],
        [400, 400],
        "",
        std::slice::from_ref(&form),
        with_form,
    );
    let hidden = pdf_with(
        &[
            ("q 1 0 0 1 50 200 cm /FmS Do Q", ""),
            ("BT /F1 12 Tf 72 300 Td (Kept) Tj ET", " /Annots [20 0 R]"),
        ],
        [400, 400],
        "",
        &[
            form,
            (
                20,
                v("<< /Type /Annot /Subtype /Square /F 2 /Rect [10 10 310 60] /AP << /N 31 0 R >> >>"),
            ),
        ],
        with_form,
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let shared = |e: &mut partridge_engine::Engine, doc: u32, spec: FlattenSpec| match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten { doc, spec }),
    ) {
        ResponseBody::Redact(RedactResponse::FlattenShared(s)) => s,
        other => panic!("{other:?}"),
    };
    // Clipped away on page 2: refused, page 2 named (not page 3), nothing changed.
    let doc = open(e, &clipped, None).unwrap();
    let s = shared(e, doc, spec(vec![0]));
    assert_eq!((s.pages, s.annotation_pages), (vec![1], vec![]));
    assert!(page_text(e, doc, 0).0.contains(secret));
    let report = flatten(e, doc, spec(vec![0, 1])).unwrap();
    assert_eq!(report.pages, 2);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, secret));
    assert!(kit::text_in_file(&out, "Third"));
    // The hidden annotation: refused, its page named; taken out with the flat page, clean.
    let doc = open(e, &hidden, None).unwrap();
    let s = shared(e, doc, spec(vec![0]));
    assert_eq!((s.pages, s.annotation_pages), (vec![], vec![1]));
    let report = flatten(
        e,
        doc,
        FlattenSpec {
            drop_shared: true,
            ..spec(vec![0])
        },
    )
    .unwrap();
    assert_eq!(report.annotations, 1);
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    assert!(!kit::text_in_file(&out, secret));
    assert!(kit::text_in_file(&out, "Kept"));
}

/// The most memory the process took (`VmHWM`, Linux), or 0 where it cannot be read.
fn peak_memory() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map_or(0, |kb| kb * 1024)
}

/// Measured by hand (`--ignored --nocapture`): the peak memory of the process for a flatten of 60
/// A4 pages in colour at 300 dpi, each drawing an image of noise over the whole page (which
/// compresses badly), next to what the budget counts for it. The engine runs in the process of
/// the test, as in every engine test.
#[test]
#[ignore = "about a minute and 2 GB of memory; run by hand to measure"]
fn peak_memory_of_a_large_flatten() {
    let (w, h) = (620usize, 877usize);
    let mut noise = Vec::with_capacity(w * h * 3);
    let mut x: u32 = 0x1234_5678;
    for _ in 0..w * h * 3 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        noise.push(x as u8);
    }
    let raw = pdf_with(
        &vec![("q 595 0 0 842 0 0 cm /Im0 Do Q", ""); 60],
        [595, 842],
        "",
        &[(
            900,
            s(
                &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8"),
                &noise,
            ),
        )],
        "/XObject << /Im0 900 0 R >>",
    );
    let mut guard = engine();
    let e = &mut guard.0;
    let before = peak_memory();
    let doc = open(e, &raw, None).unwrap();
    let report = match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten {
            doc,
            spec: FlattenSpec {
                dpi: 300,
                ..spec((0..60).collect())
            },
        }),
    ) {
        ResponseBody::Redact(RedactResponse::Flattened(r)) => r,
        other => panic!("{other:?}"),
    };
    let after = peak_memory();
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    let sizes = vec![(2481, 3508); 60];
    eprintln!(
        "MEASURE 60 A4 pages, colour, 300 dpi, noise: input {} MB, result {} MB, peak before {} MB, peak after the flatten {} MB, budget counted {} MB (limit {} MB)",
        raw.len() >> 20,
        out.len() >> 20,
        before >> 20,
        after >> 20,
        partridge_engine::flatten::memory(&sizes, false, raw.len() as u64) >> 20,
        partridge_engine::flatten::FLATTEN_MEMORY >> 20
    );
    assert_eq!(report.pages, 60);
}
