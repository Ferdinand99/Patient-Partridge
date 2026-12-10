//! The scrub as a pure function: each place on its own, in a file in the clear, with compressed
//! streams, and with an older revision; every result inside the canonical profile, read back by
//! the self-check, and the same when scrubbed again. Each case is built so that the place is the
//! only one that removes its secret: a scrub that forgets the place turns its test red.

use super::*;
use crate::selfcheck;
use partridge_pdftext::canon;
use partridge_pdftext::pdfobj::Obj;
use partridge_protocol::{CheckSpec, Needle, NeedleKind, Verdict};
use partridge_testkit::scrub::{cases, doc, file, s, v, variants, zlib, FONT, TEXT};

fn needle_spec(needle: &str) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Metadata, needle)],
        ..CheckSpec::default()
    }
}

/// The scrub without its last check against the profile, for the tests that look at what stays.
fn rewrite(bytes: &[u8], set: ScrubSet) -> Vec<u8> {
    let src = read::read(bytes).unwrap();
    let g = keys::Graph::load(&src).unwrap();
    let mut s = keys::Scrubber::new(&g, set);
    s.run().unwrap();
    write::write(&src, &g, &s, set, &mut |_| {}, None)
        .unwrap()
        .bytes
}

#[test]
fn each_place_is_taken_out_when_asked_and_stays_when_not() {
    for c in cases() {
        for (variant, bytes) in variants(&c) {
            let at = format!("{} ({variant})", c.name);
            // The input holds the secret.
            assert!(
                matches!(
                    selfcheck::scan_layers(&bytes, &needle_spec(c.needle)),
                    Verdict::Found(_)
                ),
                "{at}: the input does not hold its secret"
            );
            let out = match apply(&bytes, &c.place) {
                Ok(out) => out,
                Err(e) => panic!("{at}: {e:?}"),
            };
            let problems = canon::problems(&out);
            assert!(problems.is_empty(), "{at}: {problems:?}");
            // Gone, as the self-check reads it (with the profile), and from the place itself.
            assert_eq!(
                selfcheck::scan(&out, &needle_spec(c.needle)),
                Verdict::Clean,
                "{at}: the secret is still there"
            );
            assert!(
                !out.windows(c.needle.len())
                    .any(|w| w == c.needle.as_bytes()),
                "{at}"
            );
            // The self-check finds none of the places the scrub emptied (the two agree).
            let emptied = CheckSpec {
                scrub: c.place.union(ScrubSet::REQUIRED),
                ..CheckSpec::default()
            };
            assert_eq!(
                selfcheck::scan(&out, &emptied),
                Verdict::Clean,
                "{at}: a place stays"
            );
            // A second scrub changes nothing.
            assert_eq!(apply(&out, &c.place).unwrap(), out, "{at}: not idempotent");
            // Not asked (and not a place every scrub takes): it stays.
            if !ScrubSet::REQUIRED.contains(c.place) && variant != "in a replaced revision" {
                let kept = rewrite(&bytes, ScrubSet::REQUIRED);
                assert!(
                    matches!(
                        selfcheck::scan_layers(&kept, &needle_spec(c.needle)),
                        Verdict::Found(_)
                    ),
                    "{at}: taken out without being asked"
                );
            }
        }
    }
}

#[test]
fn the_report_counts_what_was_taken_out_and_the_survey_what_is_there() {
    for c in cases() {
        let bytes = file(&c.objs, c.trailer, false, &[]);
        let survey = survey(&bytes).unwrap();
        let (_, report) = apply_report(&bytes, c.place).unwrap();
        if c.place != ScrubSet::ONE_REVISION {
            // The survey does not read content streams (for their tags or the property lists
            // written in them).
            if c.name != "tags in content" && !c.name.ends_with("written in content") {
                assert!(
                    survey.count(c.place) > 0,
                    "survey of {}: {survey:?}",
                    c.name
                );
            }
            assert!(
                report.count(c.place) > 0,
                "report of {}: {report:?}",
                c.name
            );
        }
        // A scrub counts only what it took out.
        for (p, _) in &report.counts {
            assert!(
                c.place.union(ScrubSet::REQUIRED).contains(*p),
                "{}: counted {:?}",
                c.name,
                p.name()
            );
        }
    }
}

#[test]
fn what_stays_is_kept_whole() {
    // A document with a bit of everything that is not scrubbed: the link, the field (its name and
    // value, with values not scrubbed), the text, the page tree, the font.
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >> /Outlines 12 0 R",
        " /Annots [10 0 R 11 0 R] /Rotate 90",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (KeptName) /V (KeptValue) /Rect [100 100 200 120] /P 3 0 R >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /Link /Rect [10 10 20 20] /A << /S /URI /URI (https://example.org/kept) >> >>"),
            ),
            (12, v("<< /Type /Outlines /First 13 0 R /Last 13 0 R /Count 1 >>")),
            (13, v("<< /Title (KeptBookmark) /Parent 12 0 R /Dest [3 0 R /Fit] >>")),
        ],
    );
    let bytes = file(&objs, "", true, &[]);
    let out = apply(&bytes, &ScrubSet::REQUIRED).unwrap();
    for kept in [
        "KeptName",
        "KeptValue",
        "https://example.org/kept",
        "KeptBookmark",
        "Hello",
    ] {
        assert!(
            matches!(selfcheck::scan(&out, &needle_spec(kept)), Verdict::Found(_)),
            "{kept} is gone"
        );
    }
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/Rotate 90"));
}

#[test]
fn the_rewrite_is_one_revision_in_the_shape_of_the_profile() {
    // The quirks of real writers that the profile does not take (see the gate of the self-check):
    // a trailer key of LibreOffice, a Type 3 font with /CIDToGIDMap (Chromium), /Type /Stream on a
    // font program (Microsoft Print to PDF), content in ASCII85 and Flate (ReportLab), comments in
    // content, a cross-reference stream left as an object, and an object that nothing uses.
    let a85 = {
        // ASCII85 of zlib data of the text, by hand: the ASCII85 of the bytes, `~>` at the end.
        let z = zlib(TEXT);
        let mut out = Vec::new();
        for chunk in z.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            let mut n = u32::from_be_bytes(b);
            let mut d = [0u8; 5];
            for i in (0..5).rev() {
                d[i] = (n % 85) as u8 + b'!';
                n /= 85;
            }
            out.extend_from_slice(&d[..chunk.len() + 1]);
        }
        out.extend_from_slice(b"~>");
        out
    };
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
        (
            3,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R /F3 6 0 R >> >> /Contents [4 0 R 9 0 R] /Annots [21 0 R] >>"),
        ),
        (4, s("/Filter [/ASCII85Decode /FlateDecode]", &a85)),
        (5, v(FONT)),
        (
            6,
            v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] /CIDToGIDMap /Identity /Resources << >> >>"),
        ),
        (7, s("/Type /Stream", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f % a comment\n")),
        (8, s("/Type /XRef /W [1 2 1]", b"\x00\x00\x00\x00")),
        (9, s("", b"% a comment at the start\nBT /F3 12 Tf 10 10 Td (a) Tj ET")),
        (20, v("<< /Orphan (nothing uses me) >>")),
        (
            21,
            v("<< /Type /Annot /Subtype /Square /Rect [10 10 20 20] /PDFIUM_HasGeneratedAP true >>"),
        ),
    ];
    let bytes = file(&objs, " /DocChecksum /0123456789ABCDEF", false, &[]);
    let (out, report) = apply_report(&bytes, ScrubSet::REQUIRED).unwrap();
    let problems = canon::problems(&out);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(report.count(ScrubSet::ONE_REVISION) >= 3, "{report:?}");
    let text = String::from_utf8_lossy(&out);
    for gone in [
        "DocChecksum",
        "CIDToGIDMap",
        "ASCII85",
        "/XRef",
        "Orphan",
        "/Prev",
    ] {
        assert!(!text.contains(gone), "{gone}");
    }
    assert_eq!(text.matches("startxref").count(), 1);
    assert!(!text.contains("PDFIUM_HasGeneratedAP"));
    assert_eq!(text.matches("%%EOF").count(), 1);
    // The page has one content stream now, with both parts in it and no comment.
    assert_eq!(apply(&out, &ScrubSet::REQUIRED).unwrap(), out);
}

#[test]
fn hidden_layers_stay_and_are_reported() {
    let objs = doc(
        " /OCProperties << /OCGs [10 0 R 11 0 R] /D << /OFF [10 0 R] >> >>",
        "",
        b"/OC /L1 BDC BT /F1 12 Tf 72 200 Td (Hidden) Tj ET EMC",
        &[
            (10, v("<< /Type /OCG /Name (Hidden layer) >>")),
            (11, v("<< /Type /OCG /Name (Shown layer) >>")),
        ],
    );
    let mut objs = objs;
    objs[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> /Properties << /L1 10 0 R /S0 << /MCID 0 >> >> >> /Contents 4 0 R >>"),
    );
    let bytes = file(&objs, "", false, &[]);
    let survey = survey(&bytes).unwrap();
    assert_eq!(survey.hidden_layers, 1);
    assert_eq!(survey.hidden_pages, vec![0]);
    let (out, report) = apply_report(&bytes, ScrubSet::DEFAULT).unwrap();
    assert_eq!(report.hidden_pages, vec![0]);
    let text = String::from_utf8_lossy(&out);
    // The layers and the property that puts the content in one stay; the other property goes.
    assert!(text.contains("/OCProperties"));
    assert!(text.contains("/L1"));
    assert!(!text.contains("MCID"));
    assert!(matches!(
        selfcheck::scan(&out, &needle_spec("Hidden")),
        Verdict::Found(_)
    ));
}

#[test]
fn what_cannot_be_read_or_checked_is_refused_whole() {
    let good = file(&doc("", "", TEXT, &[]), "", false, &[]);
    assert!(apply(&good, &ScrubSet::DEFAULT).is_ok());
    // Encrypted.
    let enc = file(
        &doc(
            "",
            "",
            TEXT,
            &[(10, v("<< /Filter /Standard /V 2 /R 3 >>"))],
        ),
        " /Encrypt 10 0 R",
        false,
        &[],
    );
    assert_eq!(apply(&enc, &ScrubSet::DEFAULT), Err(ScrubError::Encrypted));
    // A stream whose length is wrong.
    let text = String::from_utf8_lossy(&good).replace(
        &format!("/Length {}", TEXT.len()),
        &format!("/Length {}", TEXT.len() + 3),
    );
    assert!(matches!(
        apply(text.as_bytes(), &ScrubSet::DEFAULT),
        Err(ScrubError::Unreadable(_))
    ));
    // A filter that is not undone.
    let lzw = file(
        &doc("", "", TEXT, &[(10, s("/Filter /Crypt", b"x"))]),
        " /Info 10 0 R",
        false,
        &[],
    );
    assert!(apply(&lzw, &ScrubSet::NONE).is_err());
    // An image codec outside the profile: refused, nothing half done.
    let jbig2 = doc(
        "",
        " /Resources << /XObject << /I 10 0 R >> >>",
        b"q 10 0 0 10 0 0 cm /I Do Q",
        &[(
            10,
            s(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode",
                b"\x00",
            ),
        )],
    );
    let mut jbig2 = jbig2;
    jbig2[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /XObject << /I 10 0 R >> >> /Contents 4 0 R >>"),
    );
    assert!(matches!(
        apply(&file(&jbig2, "", false, &[]), &ScrubSet::DEFAULT),
        Err(ScrubError::Unchecked(_))
    ));
    // Not a PDF, an empty file, a cut file.
    assert!(apply(b"", &ScrubSet::DEFAULT).is_err());
    assert!(apply(b"%PDF-1.7\n", &ScrubSet::DEFAULT).is_err());
    assert!(apply(&good[..good.len() / 2], &ScrubSet::DEFAULT).is_err());
}

#[test]
fn a_check_box_loses_its_value_and_shows_off() {
    let on = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
        b"0 0 10 10 re f",
    );
    let off = s("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"");
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >>",
        " /Annots [10 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Yes /AS /Yes /Opt [(SecretExport)] /Rect [10 10 20 20] /P 3 0 R /AP << /N << /Yes 11 0 R /Off 12 0 R >> >> >>"),
            ),
            (11, on),
            (12, off),
        ],
    );
    let bytes = file(&objs, "", false, &[]);
    let out = apply(&bytes, &ScrubSet::FIELD_VALUES).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/AS /Off"), "{text}");
    assert!(!text.contains("/V /Yes"));
    assert!(!text.contains("SecretExport"));
    // The name of the field stays: it is not a value.
    assert!(text.contains("(agree)"));
    // Without the place, all of it stays.
    let kept = apply(&bytes, &ScrubSet::NONE).unwrap();
    let text = String::from_utf8_lossy(&kept);
    assert!(text.contains("/AS /Yes") && text.contains("SecretExport"));
}

/// The pages named for a document of one page whose catalog has `ocg` hidden (object 10) and
/// whose page (`page`) and further objects draw with it in one way.
fn hidden_pages(page_extra: &str, extra: &[(u32, partridge_testkit::scrub::O)]) -> Vec<u32> {
    let mut objs = doc(
        " /OCProperties << /OCGs [10 0 R] /D << /OFF [10 0 R] >> >>",
        "",
        TEXT,
        &[(10, v("<< /Type /OCG /Name (Layer) >>"))],
    );
    objs.extend(extra.iter().cloned());
    objs[2] = (
        3,
        v(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R{page_extra} >>"
        )),
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(r.hidden_layers, 1);
    r.hidden_pages
}

#[test]
fn hidden_layers_are_found_wherever_a_page_draws_with_them() {
    let form = |res: &str| {
        s(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << {res} >>"),
            b"/OC /oc BDC 0 0 1 1 re f EMC",
        )
    };
    // Nothing draws with it.
    assert_eq!(
        hidden_pages(" /Resources << /Font << /F1 5 0 R >> >>", &[]),
        Vec::<u32>::new()
    );
    // The page's own properties.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Properties << /oc 10 0 R >> >>",
            &[]
        ),
        vec![0]
    );
    // A form two levels down.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /XObject << /A 11 0 R >> >>",
            &[
                (11, form("/XObject << /B 12 0 R >>")),
                (12, form("/Properties << /oc 10 0 R >>")),
            ]
        ),
        vec![0]
    );
    // An XObject that is itself in the layer.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /XObject << /A 11 0 R >> >>",
            &[(
                11,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /OC 10 0 R",
                    b"0 0 1 1 re f"
                )
            )]
        ),
        vec![0]
    );
    // A tiling pattern and a Type 3 font.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Pattern << /P 11 0 R >> >>",
            &[(
                11,
                s(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << /Properties << /oc 10 0 R >> >>",
                    b"0 0 1 1 re f"
                )
            )]
        ),
        vec![0]
    );
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R /F3 11 0 R >> >>",
            &[(
                11,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << >> /Encoding << /Differences [] >> /FirstChar 0 /LastChar 0 /Widths [0] /Resources << /Properties << /oc 10 0 R >> >> >>")
            )]
        ),
        vec![0]
    );
    // Resources inherited from the page tree.
    let mut objs = doc(
        " /OCProperties << /OCGs [10 0 R] /D << /OFF [10 0 R] >> >>",
        "",
        TEXT,
        &[(10, v("<< /Type /OCG /Name (Layer) >>"))],
    );
    objs[1] = (
        2,
        v("<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 5 0 R >> /Properties << /oc 10 0 R >> >> >>"),
    );
    objs[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>"),
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(r.hidden_pages, vec![0]);
    // An annotation in the layer, and one whose appearance draws in it.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> >> /Annots [11 0 R]",
            &[(
                11,
                v("<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] /OC 10 0 R >>")
            )]
        ),
        vec![0]
    );
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> >> /Annots [11 0 R]",
            &[
                (
                    11,
                    v("<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] /AP << /N << /On 12 0 R >> >> >>")
                ),
                (12, form("/Properties << /oc 10 0 R >>")),
            ]
        ),
        vec![0]
    );
    // A membership dictionary is evaluated as a reader does: its visibility expression of the
    // hidden group is hidden, its negation is shown.
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Properties << /m 11 0 R >> >>",
            &[(11, v("<< /Type /OCMD /VE [/And 10 0 R] >>"))]
        ),
        vec![0]
    );
    assert_eq!(
        hidden_pages(
            " /Resources << /Font << /F1 5 0 R >> /Properties << /m 11 0 R >> >>",
            &[(11, v("<< /Type /OCMD /VE [/Not 10 0 R] >>"))]
        ),
        Vec::<u32>::new()
    );
}

#[test]
fn private_data_of_layers_and_viewer_settings_goes() {
    let objs = doc(
        " /OCProperties << /OCGs [10 0 R] /D << /ON [10 0 R] /Creator (SecretConfigMaker) >> >> /ViewerPreferences << /HideToolbar false /PrivateNote (SecretPrivate) >>",
        "",
        TEXT,
        &[(
            10,
            v("<< /Type /OCG /Name (Layer) /Usage << /User << /Type /Ind /Name (SecretUser) >> /CreatorInfo << /Creator (Tool) /Subtype /Artwork >> /Print << /PrintState /ON >> >> /Private (SecretKey) >>"),
        )],
    );
    let bytes = file(&objs, "", false, &[]);
    let out = apply(&bytes, &ScrubSet::NONE).unwrap();
    let text = String::from_utf8_lossy(&out);
    for gone in [
        "SecretConfigMaker",
        "SecretPrivate",
        "SecretUser",
        "CreatorInfo",
        "SecretKey",
    ] {
        assert!(!text.contains(gone), "{gone}");
    }
    // The keys of the specification stay.
    for kept in ["/HideToolbar", "/PrintState", "(Layer)", "/ON"] {
        assert!(text.contains(kept), "{kept}");
    }
}

#[test]
fn things_are_counted_once_and_the_form_counts_fields() {
    // One free text comment (with its text) and one file attachment comment (with its file), which
    // share an appearance: one of each.
    let objs = doc(
        "",
        " /Annots [10 0 R 11 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /Contents (note) /AP << /N 13 0 R >> >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /FileAttachment /Rect [10 10 30 30] /FS << /Type /Filespec /F (a.txt) /EF << /F 12 0 R >> >> /AP << /N 13 0 R >> >>"),
            ),
            (12, s("/Type /EmbeddedFile", b"attached")),
            (13, s("/Type /XObject /Subtype /Form /BBox [0 0 1 1]", b"0 0 1 1 re f")),
        ],
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(
        (
            r.count(ScrubSet::ANNOT_CONTENTS),
            r.count(ScrubSet::ATTACHMENTS)
        ),
        (1, 1),
        "{r:?}"
    );
    // A group of three radio buttons and a text field with two widgets: two fields, two values.
    let mut extra = vec![(
        10,
        v("<< /FT /Btn /Ff 49152 /T (choice) /V /B /Kids [11 0 R 12 0 R 13 0 R] >>"),
    )];
    for n in 11..=13 {
        extra.push((
            n,
            v("<< /Type /Annot /Subtype /Widget /Parent 10 0 R /Rect [10 10 20 20] /P 3 0 R /AS /Off /AP << /N << /A 17 0 R /Off 17 0 R >> >> >>"),
        ));
    }
    extra.push((
        14,
        v("<< /FT /Tx /T (text) /V (typed) /Kids [15 0 R 16 0 R] >>"),
    ));
    for n in 15..=16 {
        extra.push((
            n,
            v("<< /Type /Annot /Subtype /Widget /Parent 14 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 17 0 R >> >>"),
        ));
    }
    extra.push((
        17,
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 1 1]",
            b"0 0 1 1 re f",
        ),
    ));
    let objs = doc(
        " /AcroForm << /Fields [10 0 R 14 0 R] >>",
        " /Annots [11 0 R 12 0 R 13 0 R 15 0 R 16 0 R]",
        TEXT,
        &extra,
    );
    let r = survey(&file(&objs, "", false, &[])).unwrap();
    assert_eq!(
        (r.count(ScrubSet::FORM), r.count(ScrubSet::FIELD_VALUES)),
        (2, 2),
        "{r:?}"
    );
}

#[test]
fn a_look_shared_with_a_free_text_comment_goes_with_it() {
    let objs = doc(
        "",
        " /Annots [10 0 R 11 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /FreeText /Rect [100 100 200 120] /DA (/Helv 10 Tf 0 g) /AP << /N 12 0 R >> >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /Square /Rect [100 100 200 120] /AP << /N 12 0 R >> >>"),
            ),
            (
                12,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 5 0 R >> >>",
                    b"BT /F1 10 Tf 2 5 Td (SecretSharedLook) Tj ET",
                ),
            ),
        ],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::ANNOT_CONTENTS).unwrap();
    assert_eq!(
        selfcheck::scan(&out, &needle_spec("SecretSharedLook")),
        Verdict::Clean
    );
    // The square stays, without the look.
    assert!(out.windows(7).any(|w| w == b"/Square"));
}

#[test]
fn a_typed_group_named_only_by_the_resources_is_cut_too() {
    // Named by `/Properties` of the page (for `/OC /MC0 BDC`) and by nothing else.
    let mut objs = doc(
        "",
        "",
        b"/OC /MC0 BDC BT /F1 12 Tf 10 10 Td (x) Tj ET EMC",
        &[(
            10,
            v("<< /Type /OCG /Name (Layer) /AcmeNote (SecretOnlyInResources) >>"),
        )],
    );
    objs[2] = (
        3,
        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> /Properties << /MC0 10 0 R >> >> /Contents 4 0 R >>"),
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::NONE).unwrap();
    assert!(!out.windows(21).any(|w| w == b"SecretOnlyInResources"));
}

/// Found by the fuzz target: a font program that holds `G\0 0 obj` (the word, but no object
/// header that can be read). The self-check reads data that holds `obj` as a file inside the file
/// and cannot place that word, so the profile refuses it and the scrub with it, instead of giving
/// back a file the self-check cannot judge.
#[test]
fn a_font_program_that_holds_the_word_obj_is_refused() {
    let data = include_bytes!("../../tests/fixtures/scrub/fuzz-obj-word.bin");
    let (head, file) = data.split_first_chunk::<4>().unwrap();
    let set = ScrubSet::from_bits(u32::from_le_bytes(*head) & ScrubSet::ALL.bits()).unwrap();
    match apply(file, &set) {
        Err(ScrubError::Unchecked(p)) => {
            assert!(p.iter().any(|x| x.contains("the word obj")), "{p:?}")
        }
        Err(other) => panic!("{other:?}"),
        Ok(out) => {
            let emptied = CheckSpec {
                scrub: set.union(ScrubSet::REQUIRED),
                ..CheckSpec::default()
            };
            assert_eq!(selfcheck::scan(&out, &emptied), Verdict::Clean);
        }
    }
}

/// The dictionaries that a reader finds by their place (the closed world of the profile): each
/// keeps the keys of its list only, in place and as the object a reference names, and the scrub is
/// not refused for a key of a writer's own.
#[test]
fn dictionaries_found_by_their_place_keep_only_their_keys() {
    let form = |stream: &str| {
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << >>",
            stream.as_bytes(),
        )
    };
    // Name, what is ticked, the objects, the secret that must go, and what must stay.
    type Case = (
        &'static str,
        ScrubSet,
        Vec<(u32, partridge_testkit::scrub::O)>,
        &'static str,
        &'static str,
    );
    let cases: Vec<Case> = vec![
        (
            "outline item",
            ScrubSet::NONE,
            doc(
                " /Outlines 10 0 R",
                "",
                TEXT,
                &[
                    (10, v("<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 1 >>")),
                    (
                        11,
                        v("<< /Title (Intro) /Parent 10 0 R /Dest [3 0 R /Fit] /AcmeNote (SecretOutline) >>"),
                    ),
                ],
            ),
            "SecretOutline",
            "(Intro)",
        ),
        (
            "developer extensions",
            ScrubSet::NONE,
            doc(
                " /Extensions << /ADBE << /BaseVersion /1.7 /ExtensionLevel 3 /AcmeNote (SecretExtension) >> >>",
                "",
                TEXT,
                &[],
            ),
            "SecretExtension",
            "/ExtensionLevel",
        ),
        (
            "thread information",
            ScrubSet::NONE,
            doc(
                " /Threads [10 0 R]",
                " /B [11 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Thread /F 11 0 R /I << /Title (Story) /AcmeNote (SecretThread) >> >>"),
                    ),
                    (
                        11,
                        v("<< /Type /Bead /T 10 0 R /N 11 0 R /V 11 0 R /P 3 0 R /R [0 0 100 100] >>"),
                    ),
                ],
            ),
            "SecretThread",
            "(Story)",
        ),
        (
            "navigation node",
            ScrubSet::NONE,
            doc(
                "",
                " /PresSteps << /Type /NavNode /Dur 1 /AcmeNote (SecretNavigation) >>",
                TEXT,
                &[],
            ),
            "SecretNavigation",
            "/NavNode",
        ),
        (
            "file specification of a go-to-remote link",
            ScrubSet::NONE,
            doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[(
                    10,
                    v("<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /GoToR /F << /Type /Filespec /F (other.pdf) /AcmeNote (SecretFileSpec) >> /D [0 /Fit] >> >>"),
                )],
            ),
            "SecretFileSpec",
            "(other.pdf)",
        ),
        (
            "structure element and its attributes",
            ScrubSet::NONE,
            doc(
                " /StructTreeRoot 10 0 R /MarkInfo << /Marked true >>",
                "",
                TEXT,
                &[
                    (10, v("<< /Type /StructTreeRoot /K 11 0 R >>")),
                    (
                        11,
                        v("<< /Type /StructElem /S /P /P 10 0 R /Pg 3 0 R /K 0 /AcmeNote (SecretStructure) /A << /O /UserProperties /P [<< /N (n) /V (SecretProperty) >>] >> >>"),
                    ),
                ],
            ),
            "Secret",
            "/StructElem",
        ),
        (
            "marked-content properties of no type",
            ScrubSet::NONE,
            {
                let mut o = doc(
                    "",
                    "",
                    b"/OC /MC0 BDC BT /F1 12 Tf 72 200 Td (Hello) Tj ET EMC",
                    &[(10, v("<< /Name (Layer) /AcmeNote (SecretProperties) >>"))],
                );
                o[2] = (
                    3,
                    v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 5 0 R >> /Properties << /MC0 10 0 R >> >> /Contents 4 0 R >>"),
                );
                o
            },
            "SecretProperties",
            "(Layer)",
        ),
        (
            "lock and seed value of a signature field",
            ScrubSet::FIELD_VALUES,
            doc(
                " /AcroForm << /Fields [10 0 R] /SigFlags 3 >>",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Lock << /Type /SigFieldLock /Action /Include /Fields [(Locked)] /AcmeNote (PrivateLockKey) >> /SV 11 0 R /Rect [100 100 200 120] /P 3 0 R /AP << /N 12 0 R >> >>"),
                    ),
                    (11, v("<< /Type /SV /Reasons [(Reason)] /AcmeNote (PrivateSeedKey) >>")),
                    (12, form("0 g 0 0 10 10 re f")),
                ],
            ),
            "Private",
            "(Reason)",
        ),
        (
            "a layer of no type in place",
            ScrubSet::NONE,
            doc(
                "",
                " /Annots [10 0 R]",
                TEXT,
                &[
                    (
                        10,
                        v("<< /Type /Annot /Subtype /Square /Rect [10 10 120 30] /OC << /Name (Layer) /AcmeNote (SecretInlineLayer) >> /AP << /N 11 0 R >> >>"),
                    ),
                    (11, form("0 g 0 0 10 10 re f")),
                ],
            ),
            "SecretInlineLayer",
            "(Layer)",
        ),
        (
            "a typed group that only an action names",
            ScrubSet::NONE,
            doc(
                "",
                " /Annots [11 0 R]",
                TEXT,
                &[
                    (10, v("<< /Type /OCG /Name (Layer) /AcmeNote (SecretActionLayer) >>")),
                    (
                        11,
                        v("<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /SetOCGState /State [/OFF 10 0 R] >> >>"),
                    ),
                ],
            ),
            "SecretActionLayer",
            "(Layer)",
        ),
    ];
    for (name, set, objs, secret, kept) in cases {
        let out = match apply(&file(&objs, "", false, &[]), &set) {
            Ok(out) => out,
            Err(e) => panic!("{name}: {e:?}"),
        };
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains(secret), "{name}: {text}");
        assert!(text.contains(kept), "{name}: {kept} is gone: {text}");
    }
}

/// The seed value and the lock of a signature field are what the author of the form asks of a
/// signature, not what was typed: they stay with "what was typed or chosen" (cut to their lists),
/// and go with "signature fields", with the field.
#[test]
fn a_seed_value_and_a_lock_go_with_the_signature_fields_only() {
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] /SigFlags 3 >>",
        " /Annots [10 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Lock << /Type /SigFieldLock /Action /Include /Fields [(Locked)] >> /SV << /Type /SV /Reasons [(Reason)] >> /Rect [100 100 200 120] /P 3 0 R >>"),
            ),
        ],
    );
    let raw = file(&objs, "", false, &[]);
    let text = String::from_utf8_lossy(&apply(&raw, &ScrubSet::FIELD_VALUES).unwrap()).into_owned();
    assert!(text.contains("/SV") && text.contains("(Reason)"), "{text}");
    assert!(
        text.contains("/Lock") && text.contains("(Locked)"),
        "{text}"
    );
    let text = String::from_utf8_lossy(&apply(&raw, &ScrubSet::SIGNATURES).unwrap()).into_owned();
    assert!(
        !text.contains("(Reason)") && !text.contains("(Locked)"),
        "{text}"
    );
}

/// The actions of a navigation node are actions like any other: with "scripts", a script goes.
#[test]
fn the_actions_of_a_navigation_node_go_with_scripts() {
    let objs = doc(
        "",
        " /PresSteps << /Type /NavNode /NA << /S /JavaScript /JS (app.alert(1)) >> >>",
        TEXT,
        &[],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::SCRIPTS).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("JavaScript"), "{text}");
    assert!(text.contains("/NavNode"), "{text}");
}

/// An action's `/Fields` that names a page makes no node of the page (nor of the page tree): with
/// "the whole form" the form goes and the scrub is not refused.
#[test]
fn an_action_that_names_a_page_as_a_field_does_not_pull_the_pages_into_the_form() {
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >>",
        " /Annots [10 0 R 11 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (SecretFieldValue) /Rect [10 10 120 30] /P 3 0 R >>"),
            ),
            (
                11,
                v("<< /Type /Annot /Subtype /Link /Rect [10 40 120 60] /A << /S /ResetForm /Fields [3 0 R] >> >>"),
            ),
        ],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::FORM).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("SecretFieldValue"), "{text}");
    assert!(text.contains("/Page"), "{text}");
}

/// A dictionary that no role of the profile reads (here the destination of a go-to action written
/// as a dictionary) refuses the scrub: no list says which of its keys may stay.
#[test]
fn a_dictionary_that_no_role_reads_refuses_the_scrub() {
    let objs = doc(
        "",
        " /Annots [10 0 R]",
        TEXT,
        &[(
            10,
            v("<< /Type /Annot /Subtype /Link /Rect [10 10 120 30] /A << /S /GoTo /D << /AcmeNote (SecretDestination) >> >> >>"),
        )],
    );
    match apply(&file(&objs, "", false, &[]), &ScrubSet::NONE) {
        Err(ScrubError::Unchecked(p)) => assert!(
            p.iter()
                .any(|x| x.contains("no role of the profile enters")),
            "{p:?}"
        ),
        other => panic!("{other:?}"),
    }
}

/// Found by the fuzz target: a radio button whose off appearance names an object the file does not
/// have. That entry is null and goes, so the state is not set to off (it would name an appearance
/// that is not there), and a second scrub gives the same bytes.
#[test]
fn an_off_appearance_that_names_nothing_is_no_off_state() {
    let data = include_bytes!("../../tests/fixtures/scrub/fuzz-off-state.bin");
    let (head, file) = data.split_first_chunk::<4>().unwrap();
    let set = ScrubSet::from_bits(u32::from_le_bytes(*head) & ScrubSet::ALL.bits()).unwrap();
    let out = apply(file, &set).unwrap();
    assert_eq!(
        apply(&out, &set).unwrap(),
        out,
        "a second scrub changed the bytes"
    );
}

/// "Document properties" takes the information of an article thread (its `/I`), and only that: the
/// icon of a push button (`/MK /I`, a form) is no thread's information and stays, and the
/// self-check, which reads the rule by the same place, does not take it for one.
#[test]
fn the_icon_of_a_push_button_is_not_the_information_of_a_thread() {
    let icon = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << >>",
        b"0 0 1 rg 0 0 20 20 re f",
    );
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >> /Threads [12 0 R << /Type /Thread /F 13 0 R /I << /Title (DirectThreadInfo) >> >>]",
        " /Annots [10 0 R] /B [13 0 R]",
        TEXT,
        &[
            (
                10,
                v("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (Go) /Rect [10 10 30 30] /MK << /TP 1 /I 11 0 R >> /AP << /N 11 0 R >> >>"),
            ),
            (11, icon),
            (
                12,
                v("<< /Type /Thread /F 13 0 R /I << /Title (ThreadInfo) >> >>"),
            ),
            (
                13,
                v("<< /Type /Bead /T 12 0 R /N 13 0 R /V 13 0 R /P 3 0 R /R [0 0 100 100] >>"),
            ),
        ],
    );
    let out = apply(&file(&objs, "", false, &[]), &ScrubSet::INFO).unwrap();
    let text = String::from_utf8_lossy(&out);
    // The icon stays, named by the button.
    assert!(text.contains("/MK <</TP 1/I "), "{text}");
    // The information of both threads (by a reference and in place) goes.
    assert!(!text.contains("ThreadInfo"), "{text}");
    let emptied = CheckSpec {
        scrub: ScrubSet::INFO.union(ScrubSet::REQUIRED),
        ..CheckSpec::default()
    };
    assert_eq!(selfcheck::scan(&out, &emptied), Verdict::Clean);
}

/// The self-check's rule for thread information is tied to the place as the scrub's is: a file that
/// keeps a button's icon is clean for "document properties", one that keeps a thread's information
/// (by a reference, or written in place in `/Threads`) is not.
#[test]
fn the_self_check_reads_thread_information_by_its_place() {
    let icon = s(
        "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << >>",
        b"0 0 1 rg 0 0 20 20 re f",
    );
    let button = (
        10,
        v("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (Go) /Rect [10 10 30 30] /MK << /TP 1 /I 11 0 R >> /AP << /N 11 0 R >> >>"),
    );
    let info = CheckSpec {
        scrub: ScrubSet::INFO,
        ..CheckSpec::default()
    };
    let objs = doc(
        " /AcroForm << /Fields [10 0 R] >>",
        " /Annots [10 0 R]",
        TEXT,
        &[button.clone(), (11, icon.clone())],
    );
    let kept = apply(&file(&objs, "", false, &[]), &ScrubSet::NONE).unwrap();
    assert!(String::from_utf8_lossy(&kept).contains("/MK <</TP 1/I "));
    assert_eq!(selfcheck::scan(&kept, &info), Verdict::Clean);
    let bead = (
        13,
        v("<< /Type /Bead /T 12 0 R /N 13 0 R /V 13 0 R /P 3 0 R /R [0 0 100 100] >>"),
    );
    for (threads, extra) in [
        (
            " /Threads [12 0 R]",
            vec![
                (12, v("<< /F 13 0 R /I << /Title (Story) >> >>")),
                bead.clone(),
            ],
        ),
        (" /Threads [<< /I << /Title (Story) >> >>]", vec![]),
    ] {
        let page = if extra.is_empty() { "" } else { " /B [13 0 R]" };
        let objs = doc(threads, page, TEXT, &extra);
        let kept = apply(&file(&objs, "", false, &[]), &ScrubSet::NONE).unwrap();
        assert!(
            String::from_utf8_lossy(&kept).contains("(Story)"),
            "{threads}"
        );
        assert!(
            matches!(selfcheck::scan(&kept, &info), Verdict::Found(_)),
            "{threads}"
        );
        let out = apply(&file(&objs, "", false, &[]), &ScrubSet::INFO).unwrap();
        assert!(
            !String::from_utf8_lossy(&out).contains("(Story)"),
            "{threads}"
        );
        assert_eq!(selfcheck::scan(&out, &info), Verdict::Clean, "{threads}");
    }
}

// ---- Pages made flat: who owns resources, and the last check before writing.

/// What only page 0 draws, through the form `/FmS` (31) of the resources 30.
const ONLY_FLAT: &str = "Quokka Tangerine";

/// Two pages; page 0 (made flat) draws the form `/FmS` of resources 30, page 1 (stays) shows "Kept
/// page" in `/F1`. `catalog` and `page1` are added to those dictionaries, `node` to the root of the
/// page tree, `parent` is each page's `/Parent` entry, `page1_res` page 1's resources.
fn two_pages(
    catalog: &str,
    node: &str,
    parent: &str,
    page1: &str,
    page1_res: &str,
    page1_content: &[u8],
    extra: &[(u32, partridge_testkit::scrub::O)],
) -> Vec<u8> {
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (
            2,
            v(&format!("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2{node} >>")),
        ),
        (3, v(FONT)),
        (
            4,
            v(&format!("<< /Type /Page {parent} /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R >>")),
        ),
        (5, s("", b"q 1 0 0 1 50 200 cm /FmS Do Q")),
        (
            6,
            v(&format!("<< /Type /Page {parent} /MediaBox [0 0 400 400] /Resources {page1_res} /Contents 7 0 R{page1} >>")),
        ),
        (7, s("", page1_content)),
        (
            30,
            v("<< /Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >> >>"),
        ),
        (
            31,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                format!("BT /F1 14 Tf 5 20 Td ({ONLY_FLAT}) Tj ET").as_bytes(),
            ),
        ),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

const KEPT_PAGE: &[u8] = b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET";

fn flat0() -> FlatPage {
    FlatPage::new(
        0,
        2,
        1,
        false,
        &[255, 0, 0, 0, 0, 255],
        [400.0, 0.0, 0.0, 400.0, 0.0, 0.0],
    )
}

/// The flatten of page 0 is written, holds nothing only page 0 drew, keeps page 1's text, and the
/// last check found nothing to refuse.
fn flat_and_clean(name: &str, raw: &[u8]) -> Vec<u8> {
    assert!(partridge_testkit::text_in_file(raw, ONLY_FLAT), "{name}");
    let (out, _, _) = apply_flat(raw, ScrubSet::REQUIRED, &[flat0()], None, &mut |_| {})
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    assert!(
        !partridge_testkit::text_in_file(&out, ONLY_FLAT),
        "{name}: what only the flat page drew is still there"
    );
    assert!(partridge_testkit::text_in_file(&out, "Kept page"), "{name}");
    assert_eq!(
        flat_leftovers(raw, ScrubSet::REQUIRED, &[flat0()], None),
        Ok(Vec::new()),
        "{name}"
    );
    out
}

/// The last check does not lean on the rules that cut resources: when the page that stays is
/// written with the shared resources whole (as a rule that missed an owner would write it), the
/// form only the flat page drew would be written, and the write is refused.
#[test]
fn the_last_check_of_a_flatten_refuses_what_only_a_flat_page_used() {
    let raw = two_pages("", "", "/Parent 2 0 R", "", "30 0 R", KEPT_PAGE, &[]);
    let flats = [flat0()];
    let src = read::read(&raw).unwrap();
    let g = keys::Graph::load(&src).unwrap();
    let mut s = keys::Scrubber::with_flats(&g, ScrubSet::REQUIRED, &flats);
    s.read_usage(&src);
    s.run().unwrap();
    // As the rules write it: sound.
    let mut found = vec![0];
    write::write(
        &src,
        &g,
        &s,
        ScrubSet::REQUIRED,
        &mut |_| {},
        Some(&mut found),
    )
    .unwrap();
    assert_eq!(found, Vec::<u32>::new());
    assert!(write::write(&src, &g, &s, ScrubSet::REQUIRED, &mut |_| {}, None).is_ok());
    // The page that stays with the shared resources whole.
    let Some(Obj::Dict(page)) = s.out.get_mut(&6) else {
        panic!("page 1 is not written")
    };
    for (k, x) in page.iter_mut() {
        if k == "Resources" {
            *x = Obj::Ref(30);
        }
    }
    let mut found = Vec::new();
    write::write(
        &src,
        &g,
        &s,
        ScrubSet::REQUIRED,
        &mut |_| {},
        Some(&mut found),
    )
    .unwrap();
    // The form (and nothing page 1 uses: the font, the resources themselves).
    assert_eq!(found, vec![31]);
    assert_eq!(
        write::write(&src, &g, &s, ScrubSet::REQUIRED, &mut |_| {}, None).err(),
        Some(ScrubError::Unreadable(
            "something only a flat page used would be written"
        ))
    );
    // The resources reached by a key that is no owner's: none of them is used.
    let Some(Obj::Dict(page)) = s.out.get_mut(&6) else {
        panic!("page 1 is not written")
    };
    page.retain(|(k, _)| k != "Resources");
    let Some(Obj::Dict(catalog)) = s.out.get_mut(&1) else {
        panic!("no catalog")
    };
    catalog.push(("Other".to_owned(), Obj::Ref(30)));
    let mut found = Vec::new();
    write::write(
        &src,
        &g,
        &s,
        ScrubSet::REQUIRED,
        &mut |_| {},
        Some(&mut found),
    )
    .unwrap();
    // The font too: page 1 names no resources now.
    assert_eq!(found, vec![3, 31]);
    // The images and forms of page 1 an object of their own (40), which the catalog names too:
    // reached that way, they lead on to nothing.
    s.out
        .insert(40, Obj::Dict(vec![("FmS".to_owned(), Obj::Ref(31))]));
    let Some(Obj::Dict(page)) = s.out.get_mut(&6) else {
        panic!("page 1 is not written")
    };
    page.push((
        "Resources".to_owned(),
        Obj::Dict(vec![("XObject".to_owned(), Obj::Ref(40))]),
    ));
    let Some(Obj::Dict(catalog)) = s.out.get_mut(&1) else {
        panic!("no catalog")
    };
    catalog.retain(|(k, _)| k != "Other");
    catalog.push(("Other".to_owned(), Obj::Ref(40)));
    let mut found = Vec::new();
    write::write(
        &src,
        &g,
        &s,
        ScrubSet::REQUIRED,
        &mut |_| {},
        Some(&mut found),
    )
    .unwrap();
    // The form, and the font only the form names.
    assert_eq!(found, vec![3, 31]);
}

/// The default resources of the form, when they are (or share) the pages' resources: only the
/// fonts its default appearances name stay, nothing else of them.
#[test]
fn the_default_resources_of_the_form_keep_only_the_fonts_it_names() {
    let field = |dr: &str| {
        vec![
            (
                24,
                v(&format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /V (Stays) /DA (/F1 10 Tf 0 g) /Rect [40 200 240 220] /P 6 0 R /AP << /N 25 0 R >>{dr} >>")),
            ),
            (
                25,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
                    b"/Tx BMC BT /F1 10 Tf 2 5 Td (Stays) Tj ET EMC",
                ),
            ),
        ]
    };
    let form = two_pages(
        " /AcroForm << /Fields [24 0 R] /DR 30 0 R >>",
        "",
        "/Parent 2 0 R",
        " /Annots [24 0 R]",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT_PAGE,
        &field(""),
    );
    let out = flat_and_clean("form /DR", &form);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/DR <</Font <</F1 "), "{text}");
    assert!(!text.contains("/FmS"), "{text}");
    let own = two_pages(
        " /AcroForm << /Fields [24 0 R] >>",
        "",
        "/Parent 2 0 R",
        " /Annots [24 0 R]",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT_PAGE,
        &field(" /DR 30 0 R"),
    );
    flat_and_clean("field /DR", &own);
    // A form whose appearances name no font keeps no default resources at all.
    let none = two_pages(
        " /AcroForm << /Fields [24 0 R] /DR 30 0 R >>",
        "",
        "/Parent 2 0 R",
        " /Annots [24 0 R]",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT_PAGE,
        &[
            (
                24,
                v("<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /Rect [40 200 240 220] /P 6 0 R /AP << /N 25 0 R >> >>"),
            ),
            field("")[1].clone(),
        ],
    );
    let out = flat_and_clean("no /DA", &none);
    assert!(!String::from_utf8_lossy(&out).contains("/DR"));
}

/// A Type 3 font written in place in the resources of a page that stays owns its resources: they
/// are cut to what its glyphs use; a glyph that cannot be read refuses the flatten.
#[test]
fn a_type3_font_written_in_place_owns_its_resources() {
    let font = |glyph: &[u8]| {
        two_pages(
            "",
            "",
            "/Parent 2 0 R",
            "",
            "<< /Font << /F1 3 0 R /T3 << /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 40 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources 30 0 R >> >> >>",
            b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET BT /T3 12 Tf 72 200 Td (a) Tj ET",
            &[(40, s("", glyph))],
        )
    };
    flat_and_clean(
        "type 3 in place",
        &font(b"100 0 0 0 100 100 d1 0 0 100 100 re f"),
    );
    assert_eq!(
        apply_flat(
            &font(b"100 0 0 0 100 100 d1 1+2 0 100 100 re f"),
            ScrubSet::REQUIRED,
            &[flat0()],
            None,
            &mut |_| {}
        )
        .err(),
        Some(ScrubError::Unreadable(
            "the glyphs of a Type 3 font written in place cannot be read"
        ))
    );
}

/// Every node of the page tree loses its resources, also one the pages do not name as their parent
/// (found through the lists of kids).
#[test]
fn every_node_of_the_page_tree_loses_its_resources() {
    let root = two_pages(
        "",
        " /Resources 30 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT_PAGE,
        &[],
    );
    // The node keeps no `/Resources` at all: the two pages' own are all there are.
    let resources = |out: &[u8]| String::from_utf8_lossy(out).matches("/Resources").count();
    assert_eq!(resources(&flat_and_clean("root without parents", &root)), 2);
    let inner = file(
        &[
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (
                2,
                v("<< /Type /Pages /Kids [8 0 R] /Count 2 /Resources 30 0 R >>"),
            ),
            (8, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
            (3, v(FONT)),
            (
                4,
                v("<< /Type /Page /Parent 8 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R >>"),
            ),
            (5, s("", b"q 1 0 0 1 50 200 cm /FmS Do Q")),
            (
                6,
                v("<< /Type /Page /Parent 8 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>"),
            ),
            (7, s("", KEPT_PAGE)),
            (
                30,
                v("<< /Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >> >>"),
            ),
            (
                31,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                    format!("BT /F1 14 Tf 5 20 Td ({ONLY_FLAT}) Tj ET").as_bytes(),
                ),
            ),
        ],
        "",
        false,
        &[],
    );
    assert_eq!(
        resources(&flat_and_clean("root above a node without parent", &inner)),
        2
    );
}

/// Resources of a dictionary that no content is read with keep none of their resources.
#[test]
fn resources_that_nothing_draws_with_keep_nothing_when_pages_are_made_flat() {
    let raw = two_pages(
        " /Junk << /Resources 30 0 R >>",
        "",
        "/Parent 2 0 R",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT_PAGE,
        &[],
    );
    // Written without the last check against the profile (which refuses the unknown key).
    let flats = [flat0()];
    let src = read::read(&raw).unwrap();
    let g = keys::Graph::load(&src).unwrap();
    let mut s = keys::Scrubber::with_flats(&g, ScrubSet::REQUIRED, &flats);
    s.read_usage(&src);
    s.run().unwrap();
    let mut found = vec![0];
    let out = write::write(
        &src,
        &g,
        &s,
        ScrubSet::REQUIRED,
        &mut |_| {},
        Some(&mut found),
    )
    .unwrap()
    .bytes;
    assert_eq!(found, Vec::<u32>::new());
    assert!(!partridge_testkit::text_in_file(&out, ONLY_FLAT));
    assert!(String::from_utf8_lossy(&out).contains("/Junk"));
}

/// The image of a flat page is one whole zlib stream of exactly its samples, and the flatten says
/// how far it is.
#[test]
fn the_image_of_a_flat_page_must_be_whole() {
    let raw = two_pages("", "", "/Parent 2 0 R", "", "30 0 R", KEPT_PAGE, &[]);
    let refused = |f: FlatPage| {
        apply_flat(&raw, ScrubSet::REQUIRED, &[f], None, &mut |_| {}).err()
            == Some(ScrubError::Unreadable(
                "an image of a flat page is not whole",
            ))
    };
    // A sample short, a sample more, a stream cut short, bytes after the stream, not a stream.
    let mut short = flat0();
    short.width = 3;
    assert!(refused(short));
    let mut long = flat0();
    long.width = 1;
    assert!(refused(long));
    let mut cut = flat0();
    cut.data.truncate(cut.data.len() - 3);
    assert!(refused(cut));
    let mut after = flat0();
    after.data.extend_from_slice(b"more");
    assert!(refused(after));
    let mut plain = flat0();
    plain.data = vec![255, 0, 0, 0, 0, 255];
    assert!(refused(plain));
    let mut steps = 0;
    assert!(
        apply_flat(&raw, ScrubSet::REQUIRED, &[flat0()], None, &mut |_| {
            steps += 1
        })
        .is_ok()
    );
    // The image checked, and the image written.
    assert!(steps >= 2, "{steps}");
}

// ---- Pages made flat: what stays of what they drew (closed world, `gate::shared`).

/// Page 0 (made flat) and page 1 (stays), each with its resources (`res0`, `res1`), content
/// (`c0`, `c1`) and more keys (`p0`, `p1`); page 1's `/Contents` is `contents1`. The form 31 draws
/// [`ONLY_FLAT`].
#[allow(clippy::too_many_arguments)]
fn flat_case(
    catalog: &str,
    res0: &str,
    p0: &str,
    c0: &[u8],
    res1: &str,
    p1: &str,
    contents1: &str,
    c1: &[u8],
    extra: &[(u32, partridge_testkit::scrub::O)],
) -> Vec<u8> {
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(FONT)),
        (
            4,
            v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << {res0} >> /Contents 5 0 R{p0} >>")),
        ),
        (5, s("", c0)),
        (
            6,
            v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << {res1} >> /Contents {contents1}{p1} >>")),
        ),
        (7, s("", c1)),
        (
            31,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                format!("BT /F1 14 Tf 5 20 Td ({ONLY_FLAT}) Tj ET").as_bytes(),
            ),
        ),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

/// What `gate::shared` finds when page 0 of `raw` is made flat.
fn shared_of(raw: &[u8]) -> gate::Shared {
    let flats = [flat0()];
    let src = read::read(raw).unwrap();
    let g = keys::Graph::load(&src).unwrap();
    let mut s = keys::Scrubber::with_flats(&g, ScrubSet::REQUIRED, &flats);
    s.read_usage(&src);
    s.run().unwrap();
    gate::shared(&src, &g, &s, write::info_object(&g, &s, ScrubSet::REQUIRED))
}

const F1: &str = "/Font << /F1 3 0 R >>";
const DRAWS_FORM: &str = "/Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >>";
const FORM_ON_0: &[u8] = b"q 1 0 0 1 50 200 cm /FmS Do Q";

/// A case of what stays: its name, its file, the pages and annotation pages named, and whether the
/// document holds it.
type HeldCase = (&'static str, Vec<u8>, Vec<u32>, Vec<u32>, bool);

/// Whatever way a page or an annotation that stays reaches what the flat page drew, it is named;
/// what only the document reaches refuses plainly.
#[test]
fn what_stays_of_a_flat_page_is_held_to_the_pages_and_annotations_that_keep_it() {
    let widget = |n: u32, extra: &str, ap: &str| {
        (
            n,
            v(&format!("<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (b{n}) /Rect [40 40 140 60]{extra} /AP << /N {ap} >> >>")),
        )
    };
    let look = (
        25,
        s(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 20]",
            b"0 0 1 rg 0 0 10 10 re f",
        ),
    );
    let gs = |n: u32| format!("/Font << /F1 3 0 R >> /ExtGState << /G{n} {n} 0 R >>");
    let image = |n: u32, mask: &str| {
        (
            n,
            s(
                &format!("/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8{mask}"),
                &[9u8; 16],
            ),
        )
    };
    let mask = (
        45,
        s(
            "/Type /XObject /Subtype /Image /Width 16 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            ONLY_FLAT.as_bytes(),
        ),
    );
    let t3 = |procs: &str| {
        (
            46,
            v(&format!("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 300 50] /FontMatrix [1 0 0 1 0 0] /CharProcs << {procs} >> /Encoding << /Type /Encoding /Differences [97 /a /b] >> /FirstChar 97 /LastChar 98 /Widths [300 10] /Resources << /XObject << /FmS 31 0 R >> >> >>")),
        )
    };
    let fields = |n: u32| format!(" /AcroForm << /Fields [{n} 0 R] >>");
    // (name, file, pages, annotation pages, document)
    let cases: Vec<HeldCase> = vec![
        (
            "the group of a soft mask in a graphics state both pages use",
            flat_case(
                "",
                &gs(41),
                "",
                b"/G41 gs 0 0 9 9 re f",
                &gs(41),
                "",
                "7 0 R",
                b"/G41 gs 0 0 9 9 re f",
                &[(
                    41,
                    v("<< /Type /ExtGState /SMask << /S /Luminosity /G 31 0 R >> >>"),
                )],
            ),
            vec![1],
            vec![],
            false,
        ),
        (
            "the soft mask of two images",
            flat_case(
                "",
                "/XObject << /I1 43 0 R >>",
                "",
                b"/I1 Do",
                "/XObject << /I2 44 0 R >>",
                "",
                "7 0 R",
                b"/I2 Do",
                &[
                    image(43, " /SMask 45 0 R"),
                    image(44, " /SMask 45 0 R"),
                    mask.clone(),
                ],
            ),
            vec![1],
            vec![],
            false,
        ),
        (
            "the stencil mask of two images",
            flat_case(
                "",
                "/XObject << /I1 43 0 R >>",
                "",
                b"/I1 Do",
                "/XObject << /I2 44 0 R >>",
                "",
                "7 0 R",
                b"/I2 Do",
                &[
                    image(43, " /Mask 45 0 R"),
                    image(44, " /Mask 45 0 R"),
                    mask.clone(),
                ],
            ),
            vec![1],
            vec![],
            false,
        ),
        (
            "the content of page 0 merged into page 1's",
            flat_case(
                "",
                DRAWS_FORM,
                "",
                FORM_ON_0,
                F1,
                "",
                "[5 0 R 7 0 R]",
                b"",
                &[],
            ),
            vec![1],
            vec![],
            false,
        ),
        (
            "a glyph of a Type 3 font both pages use",
            flat_case(
                "",
                "/Font << /T3 46 0 R >>",
                "",
                b"BT /T3 1 Tf (a) Tj ET",
                "/Font << /T3 46 0 R >>",
                "",
                "7 0 R",
                b"BT /T3 1 Tf (b) Tj ET",
                &[
                    t3("/a 47 0 R /b 48 0 R"),
                    (47, s("", b"300 0 0 0 300 50 d1 /FmS Do")),
                    (48, s("", b"10 0 0 0 10 10 d1 0 0 10 10 re f")),
                ],
            ),
            vec![1],
            vec![],
            false,
        ),
        (
            "the rollover icon of a button on page 1",
            flat_case(
                &fields(24),
                DRAWS_FORM,
                "",
                FORM_ON_0,
                F1,
                " /Annots [24 0 R]",
                "7 0 R",
                b"",
                &[
                    widget(24, " /P 6 0 R /MK << /RI 31 0 R >>", "25 0 R"),
                    look.clone(),
                ],
            ),
            vec![],
            vec![1],
            false,
        ),
        (
            "a widget in no page's list, on page 1 by /P",
            flat_case(
                &fields(24),
                DRAWS_FORM,
                "",
                FORM_ON_0,
                F1,
                "",
                "7 0 R",
                b"",
                &[widget(24, " /P 6 0 R", "31 0 R")],
            ),
            vec![],
            vec![1],
            false,
        ),
        (
            "a widget in no page's list and on no page",
            flat_case(
                &fields(24),
                DRAWS_FORM,
                "",
                FORM_ON_0,
                F1,
                "",
                "7 0 R",
                b"",
                &[widget(24, "", "31 0 R")],
            ),
            vec![],
            vec![],
            true,
        ),
        (
            "a widget both pages list",
            flat_case(
                &fields(24),
                F1,
                " /Annots [24 0 R]",
                b"",
                F1,
                " /Annots [24 0 R]",
                "7 0 R",
                b"",
                &[widget(24, "", "25 0 R"), look.clone()],
            ),
            vec![],
            vec![1],
            false,
        ),
        (
            "the form named only by the /P of an annotation that stays (a way back holds nothing)",
            flat_case(
                "",
                DRAWS_FORM,
                "",
                FORM_ON_0,
                F1,
                " /Annots [26 0 R]",
                "7 0 R",
                b"",
                &[(
                    26,
                    v("<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /P 31 0 R >>"),
                )],
            ),
            vec![],
            vec![],
            true,
        ),
        (
            "an outline item that names the form",
            flat_case(
                " /Outlines 60 0 R",
                DRAWS_FORM,
                "",
                FORM_ON_0,
                F1,
                "",
                "7 0 R",
                b"",
                &[
                    (
                        60,
                        v("<< /Type /Outlines /First 61 0 R /Last 61 0 R /Count 1 >>"),
                    ),
                    (61, v("<< /Title (x) /Parent 60 0 R /Dest [31 0 R /Fit] >>")),
                ],
            ),
            vec![],
            vec![],
            true,
        ),
    ];
    for (name, raw, pages, annotation_pages, document) in cases {
        assert!(partridge_testkit::text_in_file(&raw, ONLY_FLAT), "{name}");
        let found = shared_of(&raw);
        assert_eq!(
            (found.pages, found.annotation_pages, found.document),
            (pages, annotation_pages, document),
            "{name}"
        );
    }
}

/// What a flat page shares with every page and draws nothing of its own is not held to anyone:
/// fonts that are not Type 3 (and what they name, also written in place), graphics states without
/// a drawing, colour spaces, layers (named by `/Properties` or by `/OC`), `/ProcSet`, groups, the
/// beads of a thread, a resource the flat page (or a form it draws) names but does not use, a Type 3 font's dictionary alone, and a field whose widgets each have their own
/// look.
#[test]
fn what_every_page_shares_and_draws_nothing_of_is_held_to_no_one() {
    let res = |xobjects: &str| {
        format!("/Font << /F1 3 0 R /F2 49 0 R /F3 << /Type /Font /Subtype /TrueType /BaseFont /Embedded /FontDescriptor 50 0 R >> >> /ExtGState << /G1 41 0 R >> /ColorSpace << /C1 42 0 R >> /Properties << /L1 43 0 R >> /ProcSet 44 0 R /XObject << {xobjects} >>")
    };
    let ops = |draws: &str| {
        format!("/G1 gs /C1 cs 1 sc 0 0 9 9 re f /OC /L1 BDC 0 0 1 1 re f EMC BT /F1 9 Tf (x) Tj /F2 9 Tf (y) Tj /F3 9 Tf (z) Tj ET {draws}")
    };
    let image = |oc: &str| {
        s(
            &format!("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8{oc}"),
            &[7],
        )
    };
    let common = |n: u32| -> Vec<(u32, partridge_testkit::scrub::O)> {
        vec![
            (41, v("<< /Type /ExtGState /CA 0.5 /ca 0.5 >>")),
            (42, v("[/ICCBased 45 0 R]")),
            (45, s("/N 1", b"profile bytes")),
            (43, v("<< /Type /OCG /Name (Layer) >>")),
            (44, v("[/PDF /Text]")),
            (46, v("<< /S /Transparency /CS 42 0 R >>")),
            (
                49,
                v("<< /Type /Font /Subtype /TrueType /BaseFont /Embedded /FontDescriptor 50 0 R >>"),
            ),
            (
                50,
                v("<< /Type /FontDescriptor /FontName /Embedded /Flags 32 /FontFile2 51 0 R >>"),
            ),
            (51, s("", &[0u8, 1, 0, 0])),
            (52 + n, v("<< /T 60 0 R /P 4 0 R /N 53 0 R /V 53 0 R /R [0 0 9 9] >>")),
            // An image of each page in the layer; a form of page 0 whose resources name the
            // image only page 1 draws (its content does not).
            (54, image(" /OC 43 0 R")),
            (55, image(" /OC 43 0 R")),
            (
                56,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /XObject << /Im 57 0 R >> >>",
                    b"0 g 0 0 1 1 re f",
                ),
            ),
            (57, image("")),
        ]
    };
    let mut extra = common(0);
    extra.extend([
        (
            53,
            v("<< /T 60 0 R /P 6 0 R /N 52 0 R /V 52 0 R /R [0 0 9 9] >>"),
        ),
        (60, v("<< /Type /Thread /F 52 0 R >>")),
    ]);
    let catalog = " /OCProperties << /OCGs [43 0 R] /D << /Order [43 0 R] >> >> /Threads [60 0 R]";
    let raw = flat_case(
        catalog,
        &res("/I 54 0 R /Fm 56 0 R"),
        " /Group 46 0 R /B [52 0 R]",
        ops("/I Do /Fm Do").as_bytes(),
        &res("/I 55 0 R /Im 57 0 R"),
        " /Group 46 0 R /B [53 0 R]",
        "7 0 R",
        ops("/I Do /Im Do").as_bytes(),
        &extra,
    );
    assert!(shared_of(&raw).is_empty(), "{:?}", shared_of(&raw));
    // A resource the flat page names but does not draw, which page 1 draws.
    let raw = flat_case(
        "",
        DRAWS_FORM,
        "",
        b"BT /F1 9 Tf (x) Tj ET",
        DRAWS_FORM,
        "",
        "7 0 R",
        FORM_ON_0,
        &[],
    );
    assert!(shared_of(&raw).is_empty(), "{:?}", shared_of(&raw));
    // A Type 3 font both pages use whose glyphs are no objects of their own: its dictionary alone.
    let raw = flat_case(
        "",
        "/Font << /T3 46 0 R >>",
        "",
        b"BT /T3 1 Tf (a) Tj ET",
        "/Font << /T3 46 0 R >>",
        "",
        "7 0 R",
        b"BT /T3 1 Tf (a) Tj ET",
        &[(
            46,
            v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>"),
        )],
    );
    assert!(shared_of(&raw).is_empty(), "{:?}", shared_of(&raw));
    // One field, a widget on each page with a look of its own: the way up to the field and down
    // to the other widget is no drawing of the flat page.
    let raw = flat_case(
        " /AcroForm << /Fields [20 0 R] >>",
        F1,
        " /Annots [21 0 R]",
        b"",
        F1,
        " /Annots [22 0 R]",
        "7 0 R",
        b"",
        &[
            (20, v("<< /FT /Tx /T (both) /V (Shared) /Kids [21 0 R 22 0 R] >>")),
            (
                21,
                v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [0 0 9 9] /P 4 0 R /AP << /N 31 0 R >> >>"),
            ),
            (
                22,
                v("<< /Type /Annot /Subtype /Widget /Parent 20 0 R /Rect [0 0 9 9] /P 6 0 R /AP << /N 23 0 R >> >>"),
            ),
            (23, s("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"0 g 0 0 9 9 re f")),
        ],
    );
    assert!(shared_of(&raw).is_empty(), "{:?}", shared_of(&raw));
}

/// The answers of a flatten: named pages or annotations refuse it with the offer, taking the offer
/// for annotations writes the file without them, and what the document holds refuses it plainly.
#[test]
fn a_flatten_refuses_what_stays_of_its_pages_and_takes_the_annotations_on_the_offer() {
    let widget = |p: &str| {
        flat_case(
            " /AcroForm << /Fields [24 0 R] >>",
            DRAWS_FORM,
            "",
            FORM_ON_0,
            F1,
            "",
            "7 0 R",
            KEPT_PAGE,
            &[(
                24,
                v(&format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (u) /Rect [0 0 9 9]{p} /AP << /N 31 0 R >> >>")),
            )],
        )
    };
    let run = |raw: &[u8], drop: bool| {
        apply_flat_with(raw, ScrubSet::REQUIRED, &[flat0()], None, drop, &mut |_| {})
    };
    assert_eq!(
        run(&widget(" /P 6 0 R"), false).err(),
        Some(ScrubError::Shared {
            pages: vec![],
            annotation_pages: vec![1]
        })
    );
    let (out, _, drops) = run(&widget(" /P 6 0 R"), true).unwrap();
    assert_eq!(drops.shared, 1);
    assert!(!partridge_testkit::text_in_file(&out, ONLY_FLAT));
    assert!(partridge_testkit::text_in_file(&out, "Kept page"));
    assert_eq!(
        run(&widget(""), true).err(),
        Some(ScrubError::SharedDocument)
    );
    assert_eq!(
        ScrubError::SharedDocument.into_failure().0,
        partridge_protocol::ErrorCode::FlattenSharedDocument
    );
}
